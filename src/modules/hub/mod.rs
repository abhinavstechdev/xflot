pub mod calculator;
pub mod calendar;
pub mod clipboard;
pub mod color_picker;
pub mod launcher;
pub mod notes;
pub mod notif_center;
pub mod screenshot;
pub mod search;
pub mod tasks;
pub mod translator;
pub mod world_clock;

use crate::core::config::{HubConfig, HubLayoutMode, ToolId};
use crate::core::events::{EventBus, SmartActivityEvent};
use calculator::CalculatorState;
use calendar::CalendarManager;
use clipboard::ClipboardManager;
use color_picker::ColorPickerState;
use launcher::AppLauncherManager;
use notes::NotesManager;
use notif_center::NotifCenterView;
use screenshot::ScreenshotToolState;
use search::UniversalSearchState;
use tasks::TasksManager;
use translator::TranslatorState;
use world_clock::WorldClockManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTextTarget {
    SearchQuery,
    ClipboardSearch,
    NoteBody,
    NoteSearch,
    LauncherSearch,
    TaskDraft,
    CalendarDraft,
    CalcExpr,
    ClockSearch,
    TranslatorSource,
    NotifSearch,
}

/// Centralized, lazy-loaded Productivity Hub coordinator.
/// Heavy tool caches are only initialized when first accessed and released when closed.
pub struct ProductivityHub {
    pub active_tool: Option<ToolId>,
    pub customize_mode: bool,
    pub tool_origin_rect: Option<(f32, f32, f32, f32)>,
    pub dragging_tool: Option<ToolId>,
    pub focused_index: Option<usize>,
    pub text_focus: Option<ActiveTextTarget>,
    pub clipboard: Option<ClipboardManager>,
    pub notes: Option<NotesManager>,
    pub launcher: Option<AppLauncherManager>,
    pub search: Option<UniversalSearchState>,
    pub tasks: Option<TasksManager>,
    pub calendar: Option<CalendarManager>,
    pub screenshot: Option<ScreenshotToolState>,
    pub calculator: Option<CalculatorState>,
    pub world_clock: Option<WorldClockManager>,
    pub translator: Option<TranslatorState>,
    pub color_picker: Option<ColorPickerState>,
    pub notif_center: NotifCenterView,
    last_reminder_hhmm: String,
}

impl Default for ProductivityHub {
    fn default() -> Self {
        Self {
            active_tool: None,
            customize_mode: false,
            tool_origin_rect: None,
            dragging_tool: None,
            focused_index: None,
            text_focus: None,
            clipboard: None,
            notes: None,
            launcher: None,
            search: None,
            tasks: None,
            calendar: None,
            screenshot: None,
            calculator: None,
            world_clock: None,
            translator: None,
            color_picker: None,
            notif_center: NotifCenterView::default(),
            last_reminder_hhmm: String::new(),
        }
    }
}

impl ProductivityHub {
    pub fn open_tool(&mut self, tool: ToolId, origin: Option<(f32, f32, f32, f32)>, cfg: &HubConfig) {
        self.active_tool = Some(tool);
        self.tool_origin_rect = origin;
        self.dragging_tool = None;
        self.text_focus = match tool {
            ToolId::Search => Some(ActiveTextTarget::SearchQuery),
            ToolId::Notes => Some(ActiveTextTarget::NoteBody),
            ToolId::Calculator => Some(ActiveTextTarget::CalcExpr),
            ToolId::Translator => Some(ActiveTextTarget::TranslatorSource),
            ToolId::Tasks => Some(ActiveTextTarget::TaskDraft),
            ToolId::Clipboard => Some(ActiveTextTarget::ClipboardSearch),
            ToolId::Launcher => Some(ActiveTextTarget::LauncherSearch),
            _ => None,
        };
        match tool {
            ToolId::Clipboard => {
                self.clipboard_mut().ensure_loaded(cfg.clipboard_persist);
            }
            ToolId::Notes => {
                self.notes_mut().ensure_loaded();
            }
            ToolId::Launcher => {
                self.launcher_mut().ensure_visible_icons(12);
            }
            ToolId::Search => {
                self.search_mut();
                self.launcher_mut().ensure_loaded();
                self.refresh_search(cfg);
            }
            ToolId::Tasks => {
                self.tasks_mut().ensure_loaded();
            }
            ToolId::Calendar => {
                self.calendar_mut().ensure_loaded();
            }
            ToolId::Screenshot => {
                self.screenshot_mut();
            }
            ToolId::Calculator => {
                self.calculator_mut();
            }
            ToolId::WorldClock => {
                self.world_clock_mut().ensure_loaded();
            }
            ToolId::Translator => {
                self.translator_mut();
            }
            ToolId::ColorPicker => {
                self.color_picker_mut().ensure_loaded();
            }
            ToolId::NotifCenter => {}
        }
    }

    pub fn close_tool(&mut self) {
        if let Some(ref mut l) = self.launcher {
            l.release_heavy_resources();
        }
        if let Some(ref mut s) = self.search {
            s.release_cache();
        }
        if let Some(ref mut cp) = self.color_picker {
            cp.release_heavy_resources();
        }
        self.active_tool = None;
        self.text_focus = None;
    }

    pub fn release_inactive_resources(&mut self) {
        if let Some(ref mut l) = self.launcher {
            l.release_heavy_resources();
        }
        if let Some(ref mut s) = self.search {
            s.release_cache();
        }
        if let Some(ref mut cp) = self.color_picker {
            cp.release_heavy_resources();
        }
    }

    pub fn clipboard_mut(&mut self) -> &mut ClipboardManager {
        self.clipboard.get_or_insert_with(ClipboardManager::default)
    }

    pub fn refresh_search(&mut self, cfg: &HubConfig) {
        let enabled = cfg.enabled_tools();
        if self.search.is_none() {
            self.search = Some(UniversalSearchState::default());
        }
        if self.launcher.is_none() {
            self.launcher = Some(AppLauncherManager::default());
        }
        if self.notes.is_none() {
            let mut n = NotesManager::default();
            n.ensure_loaded();
            self.notes = Some(n);
        }
        if self.tasks.is_none() {
            let mut t = TasksManager::default();
            t.ensure_loaded();
            self.tasks = Some(t);
        }
        if self.clipboard.is_none() {
            let mut c = ClipboardManager::default();
            c.ensure_loaded(cfg.clipboard_persist);
            self.clipboard = Some(c);
        }
        let s = self.search.as_mut().unwrap();
        let l = self.launcher.as_mut().unwrap();
        let n = self.notes.as_mut().unwrap();
        let t = self.tasks.as_mut().unwrap();
        let c = self.clipboard.as_ref().unwrap();
        s.refresh(&enabled, l, n, t, c);
    }
    pub fn notes_mut(&mut self) -> &mut NotesManager {
        self.notes.get_or_insert_with(NotesManager::default)
    }
    pub fn launcher_mut(&mut self) -> &mut AppLauncherManager {
        self.launcher.get_or_insert_with(AppLauncherManager::default)
    }
    pub fn search_mut(&mut self) -> &mut UniversalSearchState {
        self.search.get_or_insert_with(UniversalSearchState::default)
    }
    pub fn tasks_mut(&mut self) -> &mut TasksManager {
        self.tasks.get_or_insert_with(TasksManager::default)
    }
    pub fn calendar_mut(&mut self) -> &mut CalendarManager {
        self.calendar.get_or_insert_with(CalendarManager::default)
    }
    pub fn screenshot_mut(&mut self) -> &mut ScreenshotToolState {
        self.screenshot.get_or_insert_with(ScreenshotToolState::new)
    }
    pub fn calculator_mut(&mut self) -> &mut CalculatorState {
        self.calculator.get_or_insert_with(CalculatorState::default)
    }
    pub fn world_clock_mut(&mut self) -> &mut WorldClockManager {
        self.world_clock.get_or_insert_with(WorldClockManager::default)
    }
    pub fn translator_mut(&mut self) -> &mut TranslatorState {
        self.translator.get_or_insert_with(TranslatorState::default)
    }
    pub fn color_picker_mut(&mut self) -> &mut ColorPickerState {
        self.color_picker.get_or_insert_with(ColorPickerState::default)
    }

    pub fn wants_keyboard_typing(&self) -> bool {
        self.text_focus.is_some()
            || matches!(
                self.active_tool,
                Some(ToolId::Search | ToolId::Notes | ToolId::Calculator | ToolId::Translator)
            )
    }

    pub fn step_focus(&mut self, dx: i32, dy: i32, layout: HubLayoutMode, count: usize) {
        if count == 0 {
            self.focused_index = None;
            return;
        }
        let max_vis = if layout == HubLayoutMode::List && !self.customize_mode {
            count.min(5)
        } else {
            count.min(12)
        };
        if max_vis == 0 {
            self.focused_index = None;
            return;
        }
        let cur = self.focused_index.unwrap_or(0).min(max_vis - 1) as i32;
        let next = if layout == HubLayoutMode::List && !self.customize_mode {
            (cur + dx + dy).rem_euclid(max_vis as i32) as usize
        } else {
            let step = dx + dy * 4;
            (cur + step).rem_euclid(max_vis as i32) as usize
        };
        self.focused_index = Some(next);
    }

    pub fn focused_tool(&self, tools: &[ToolId]) -> Option<ToolId> {
        let idx = self.focused_index?;
        tools.get(idx).copied()
    }

    pub fn poll_reminders(&mut self, cfg: &HubConfig) -> Vec<SmartActivityEvent> {
        let mut events = Vec::new();
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let hhmm = format!("{:02}:{:02}", st.wHour, st.wMinute);
        if hhmm == self.last_reminder_hhmm {
            return events;
        }
        self.last_reminder_hhmm = hhmm.clone();
        if cfg.is_enabled(ToolId::Tasks) {
            events.extend(self.tasks_mut().poll_due_reminders(&hhmm));
        }
        if cfg.is_enabled(ToolId::Calendar) {
            events.extend(self.calendar_mut().poll_event_reminders(
                st.wYear as i32,
                st.wMonth as u32,
                st.wDay as u32,
                &hhmm,
            ));
        }
        events
    }

    pub fn handle_clipboard_update(&mut self, cfg: &HubConfig) {
        if !cfg.is_enabled(ToolId::Clipboard) || !cfg.clipboard_enabled {
            return;
        }
        if clipboard::is_foreground_app_sensitive(&cfg.clipboard_sensitive_apps) {
            return;
        }
        unsafe {
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::DataExchange::{
                CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            };
            use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
            use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
            if OpenClipboard(None).is_err() {
                return;
            }
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
                if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                    let hglob = windows::Win32::Foundation::HGLOBAL(h.0);
                    let ptr = GlobalLock(hglob) as *const u16;
                    if !ptr.is_null() {
                        let mut len = 0usize;
                        while len < 4096 && *ptr.add(len) != 0 {
                            len += 1;
                        }
                        let txt = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                        let _ = GlobalUnlock(hglob);
                        let _ = CloseClipboard();
                        self.clipboard_mut().push_text(
                            txt,
                            cfg.clipboard_limit,
                            cfg.clipboard_expiry_hours,
                            cfg.clipboard_persist,
                        );
                        return;
                    }
                }
            } else if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                let _ = CloseClipboard();
                self.clipboard_mut().push_image_notice(
                    "Clipboard Image (DIB)".into(),
                    cfg.clipboard_limit,
                    cfg.clipboard_persist,
                );
                let _ = HANDLE::default();
                return;
            }
            let _ = CloseClipboard();
        }
    }

    pub fn handle_char_input(&mut self, ch: char, cfg: &HubConfig, bus: &EventBus) -> bool {
        if ch.is_control() && ch != '\r' && ch != '\n' {
            return false;
        }
        match self.active_tool {
            Some(ToolId::Search) => {
                if !ch.is_control() {
                    let s = self.search_mut();
                    if s.query.len() < 64 {
                        s.query.push(ch);
                        self.refresh_search(cfg);
                        return true;
                    }
                }
            }
            Some(ToolId::Notes) => {
                self.notes_mut().push_char(ch);
                return true;
            }
            Some(ToolId::Calculator) => {
                self.calculator_mut().push_char(ch);
                return true;
            }
            Some(ToolId::Tasks) => {
                if ch == '\r' || ch == '\n' {
                    self.tasks_mut().commit_draft();
                    return true;
                } else if !ch.is_control() {
                    let t = self.tasks_mut();
                    if t.draft_title.len() < 64 {
                        t.draft_title.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::Calendar) => {
                if ch == '\r' || ch == '\n' {
                    let c = self.calendar_mut();
                    let (y, m, d) = (c.view_year, c.view_month, c.selected_day);
                    let tm = c.draft_time.clone();
                    let title = std::mem::take(&mut c.draft_title);
                    c.add_event(y, m, d, &tm, &title);
                    return true;
                } else if !ch.is_control() {
                    let c = self.calendar_mut();
                    if c.draft_title.len() < 48 {
                        c.draft_title.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::Clipboard) => {
                if !ch.is_control() {
                    let c = self.clipboard_mut();
                    if c.search_query.len() < 48 {
                        c.search_query.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::Launcher) => {
                if !ch.is_control() {
                    let l = self.launcher_mut();
                    if l.search_query.len() < 48 {
                        l.search_query.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::WorldClock) => {
                if !ch.is_control() {
                    let w = self.world_clock_mut();
                    if w.search_query.len() < 36 {
                        w.search_query.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::Translator) => {
                if ch == '\r' || ch == '\n' {
                    self.translator_mut()
                        .trigger_translate(cfg.translator_online_allowed, bus);
                    return true;
                } else if !ch.is_control() {
                    let tr = self.translator_mut();
                    if tr.source_text.len() < 160 {
                        tr.source_text.push(ch);
                        return true;
                    }
                }
            }
            Some(ToolId::NotifCenter) => {
                if !ch.is_control() && self.notif_center.search_query.len() < 48 {
                    self.notif_center.search_query.push(ch);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn handle_backspace(&mut self) -> bool {
        match self.active_tool {
            Some(ToolId::Search) => self.search_mut().query.pop().is_some(),
            Some(ToolId::Notes) => {
                self.notes_mut().backspace();
                true
            }
            Some(ToolId::Calculator) => {
                self.calculator_mut().push_token("DEL");
                true
            }
            Some(ToolId::Tasks) => self.tasks_mut().draft_title.pop().is_some(),
            Some(ToolId::Calendar) => self.calendar_mut().draft_title.pop().is_some(),
            Some(ToolId::Clipboard) => self.clipboard_mut().search_query.pop().is_some(),
            Some(ToolId::Launcher) => self.launcher_mut().search_query.pop().is_some(),
            Some(ToolId::WorldClock) => self.world_clock_mut().search_query.pop().is_some(),
            Some(ToolId::Translator) => self.translator_mut().source_text.pop().is_some(),
            Some(ToolId::NotifCenter) => self.notif_center.search_query.pop().is_some(),
            _ => false,
        }
    }
}
