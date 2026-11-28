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
pub mod text_edit;
pub mod translator;
pub mod world_clock;

use crate::core::config::{HubConfig, HubLayoutMode, ProductivityToolPersistence, ToolId};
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
use text_edit::TextEditState;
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
    TaskEdit(u64),
    TaskDue,
    CalendarDraft,
    CalendarTime,
    CalcExpr,
    ClockSearch,
    TranslatorSource,
    NotifSearch,
    ColorHex,
    ColorRgb,
}

impl ActiveTextTarget {
    pub fn is_multiline(self) -> bool {
        matches!(self, Self::NoteBody)
    }

    pub fn max_len(self) -> usize {
        match self {
            Self::NoteBody => 8192,
            Self::TranslatorSource => 160,
            Self::CalcExpr => 96,
            Self::SearchQuery | Self::TaskDraft | Self::TaskEdit(_) => 64,
            Self::CalendarTime | Self::TaskDue | Self::ColorHex => 16,
            Self::ColorRgb => 28,
            _ => 48,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubNavState {
    HubReady,
    OpeningTool(ToolId),
    ToolActive(ToolId),
    ClosingTool,
    RestoringHub,
}

impl HubNavState {
    pub fn label(self) -> &'static str {
        match self {
            Self::HubReady => "HubReady",
            Self::OpeningTool(_) => "OpeningTool",
            Self::ToolActive(_) => "ToolActive",
            Self::ClosingTool => "ClosingTool",
            Self::RestoringHub => "RestoringHub",
        }
    }
}

const HUB_TRANSITION_TIMEOUT_MS: u64 = 450;

fn diag_hub_enabled() -> bool {
    std::env::var_os("XFLOT_DIAG_HUB").is_some()
}

/// Centralized, lazy-loaded Productivity Hub coordinator.
/// Heavy tool caches are only initialized when first accessed and released when closed.
pub struct ProductivityHub {
    pub nav_state: HubNavState,
    pub nav_state_since: std::time::Instant,
    pub active_tool: Option<ToolId>,
    /// Monotonically incremented on every open/close/cancel transition so stale animations
    /// or callbacks from superseded transitions can never corrupt current navigation state.
    pub transition_id: u64,
    /// Brief interaction lock while an open transition is actively initializing.
    pub interaction_locked: bool,
    pub customize_mode: bool,
    pub tool_origin_rect: Option<(f32, f32, f32, f32)>,
    pub dragging_tool: Option<ToolId>,
    pub focused_index: Option<usize>,
    pub text_focus: Option<ActiveTextTarget>,
    pub active_editor: TextEditState,
    editor_synced_target: Option<ActiveTextTarget>,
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
    pub last_user_note_edit_at: Option<std::time::Instant>,
    pub user_editing_note_id: Option<u64>,
}

impl Default for ProductivityHub {
    fn default() -> Self {
        Self {
            nav_state: HubNavState::HubReady,
            nav_state_since: std::time::Instant::now(),
            active_tool: None,
            transition_id: 0,
            interaction_locked: false,
            customize_mode: false,
            tool_origin_rect: None,
            dragging_tool: None,
            focused_index: None,
            text_focus: None,
            active_editor: TextEditState::default(),
            editor_synced_target: None,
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
            last_user_note_edit_at: None,
            user_editing_note_id: None,
        }
    }
}

impl ProductivityHub {
    pub fn open_tool(&mut self, tool: ToolId, origin: Option<(f32, f32, f32, f32)>, cfg: &HubConfig) -> u64 {
        self.deactivate_transient_interactions();
        self.transition_id = self.transition_id.wrapping_add(1).max(1);
        self.active_tool = Some(tool);
        self.nav_state = HubNavState::OpeningTool(tool);
        self.nav_state_since = std::time::Instant::now();
        self.tool_origin_rect = origin;
        self.dragging_tool = None;
        self.interaction_locked = false;
        if diag_hub_enabled() {
            eprintln!(
                "[HUB-NAV] tx={} -> OpeningTool({:?}) origin={:?}",
                self.transition_id, tool, origin
            );
        }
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
        if let Some(tf) = self.text_focus {
            self.focus_text_target(tf);
        } else {
            self.clear_text_focus();
        }
        self.transition_id
    }

    /// Deterministically and idempotently closes the active tool while triggering an
    /// animated morph back to `HubReady` (`RestoringHub -> HubReady`).
    pub fn close_tool(&mut self) {
        let was_tool = self.active_tool;
        let was_nav = self.nav_state;
        self.nav_state = HubNavState::ClosingTool;
        self.nav_state_since = std::time::Instant::now();
        self.transition_id = self.transition_id.wrapping_add(1).max(1);
        self.interaction_locked = false;
        self.deactivate_transient_interactions();
        self.release_inactive_resources();
        self.active_tool = None;
        self.clear_text_focus();
        self.tool_origin_rect = None;
        self.nav_state = HubNavState::RestoringHub;
        self.nav_state_since = std::time::Instant::now();
        if diag_hub_enabled() {
            eprintln!(
                "[HUB-NAV] tx={} close_tool({:?}, from={}) -> RestoringHub (active_tool=None)",
                self.transition_id,
                was_tool,
                was_nav.label()
            );
        }
    }

    /// Immediately completes tool cleanup and lands directly in `HubReady` (idempotent).
    /// Used when an interruption (e.g. ReturnToHub collapse or cancelled temporary capture)
    /// must leave zero lingering transitions or overlays before the next expand.
    pub fn close_tool_immediate(&mut self) {
        let was_tool = self.active_tool;
        self.transition_id = self.transition_id.wrapping_add(1).max(1);
        self.interaction_locked = false;
        self.deactivate_transient_interactions();
        self.release_inactive_resources();
        self.active_tool = None;
        self.clear_text_focus();
        self.tool_origin_rect = None;
        self.nav_state = HubNavState::HubReady;
        self.nav_state_since = std::time::Instant::now();
        if diag_hub_enabled() && was_tool.is_some() {
            eprintln!(
                "[HUB-NAV] tx={} close_tool_immediate({:?}) -> HubReady (active_tool=None)",
                self.transition_id, was_tool
            );
        }
    }

    /// Applies the configured `ProductivityToolPersistence` policy when the island collapses.
    /// Returns `true` if a tool was closed (meaning `tool_morph` must reset to `0.0`),
    /// or `false` if an active persistent tool session was preserved (`tool_morph` stays `1.0`).
    pub fn handle_island_collapse(&mut self, policy: ProductivityToolPersistence) -> bool {
        let picking_was_active = self.color_picker.as_ref().map(|c| c.picking).unwrap_or(false);
        // Never allow hidden tools to keep desktop color sampling, drags, or heavy GPU/bitmap caches.
        self.deactivate_transient_interactions();
        self.release_inactive_resources();
        self.interaction_locked = false;
        self.focused_index = None;

        let Some(tool) = self.active_tool else {
            self.nav_state = HubNavState::HubReady;
            self.tool_origin_rect = None;
            return true;
        };

        let should_close = match policy {
            ProductivityToolPersistence::ResumeLast => false,
            ProductivityToolPersistence::ReturnToHub => true,
            ProductivityToolPersistence::Smart => {
                // Temporary screen-interaction operations (active screen sampling or Screenshot)
                // cancel cleanly back to the Hub; persistent tools stay open with their session.
                matches!(tool, ToolId::Screenshot)
                    || (tool == ToolId::ColorPicker && picking_was_active)
            }
        };

        if should_close {
            if diag_hub_enabled() {
                eprintln!(
                    "[HUB-COLLAPSE] policy={:?} closing tool={:?} (picking_was_active={})",
                    policy, tool, picking_was_active
                );
            }
            self.close_tool_immediate();
            true
        } else {
            self.transition_id = self.transition_id.wrapping_add(1).max(1);
            self.nav_state = HubNavState::ToolActive(tool);
            self.nav_state_since = std::time::Instant::now();
            self.tool_origin_rect = None;
            if diag_hub_enabled() {
                eprintln!(
                    "[HUB-COLLAPSE] policy={:?} preserving tool={:?} -> ToolActive (tx={})",
                    policy, tool, self.transition_id
                );
            }
            false
        }
    }

    pub fn deactivate_transient_interactions(&mut self) {
        self.dragging_tool = None;
        self.interaction_locked = false;
        if let Some(ref mut cp) = self.color_picker {
            if cp.picking && diag_hub_enabled() {
                eprintln!("[HUB-CLEANUP] Cancelled ColorPicker screen sampling");
            }
            cp.picking = false;
        }
    }

    /// Advances the navigation state machine using the current `transition_id` guard and
    /// bounded transition timeout so superseded callbacks can never alter current state.
    pub fn tick_nav_state_machine(&mut self, tool_morph_val: f32, tool_morph_settled: bool) -> bool {
        let expected_tx = self.transition_id;
        let elapsed_ms = self.nav_state_since.elapsed().as_millis() as u64;
        let prev = self.nav_state;
        if expected_tx != self.transition_id {
            return false;
        }
        match self.nav_state {
            HubNavState::OpeningTool(t) => {
                if self.active_tool != Some(t) {
                    self.nav_state = HubNavState::HubReady;
                    self.interaction_locked = false;
                } else if (tool_morph_settled && tool_morph_val >= 0.96)
                    || elapsed_ms >= HUB_TRANSITION_TIMEOUT_MS
                {
                    self.nav_state = HubNavState::ToolActive(t);
                    self.nav_state_since = std::time::Instant::now();
                    self.interaction_locked = false;
                }
            }
            HubNavState::ToolActive(t) => {
                if self.active_tool != Some(t) {
                    self.nav_state = HubNavState::HubReady;
                    self.nav_state_since = std::time::Instant::now();
                    self.interaction_locked = false;
                }
            }
            HubNavState::ClosingTool | HubNavState::RestoringHub => {
                if self.active_tool.is_some() {
                    // Superseded by a new open_tool()
                    if let Some(t) = self.active_tool {
                        self.nav_state = HubNavState::OpeningTool(t);
                        self.nav_state_since = std::time::Instant::now();
                    }
                } else if (tool_morph_settled && tool_morph_val <= 0.04)
                    || elapsed_ms >= HUB_TRANSITION_TIMEOUT_MS
                {
                    self.nav_state = HubNavState::HubReady;
                    self.nav_state_since = std::time::Instant::now();
                    self.interaction_locked = false;
                }
            }
            HubNavState::HubReady => {
                if let Some(t) = self.active_tool {
                    self.nav_state = HubNavState::ToolActive(t);
                    self.nav_state_since = std::time::Instant::now();
                }
                self.interaction_locked = false;
            }
        }
        if diag_hub_enabled() && prev != self.nav_state {
            eprintln!(
                "[HUB-NAV] tx={} {} -> {}",
                self.transition_id,
                prev.label(),
                self.nav_state.label()
            );
        }
        prev != self.nav_state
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
                Some(ToolId::Search | ToolId::Notes | ToolId::Translator)
            )
    }

    pub fn active_text_string(&self, target: ActiveTextTarget) -> String {
        match target {
            ActiveTextTarget::SearchQuery => self
                .search
                .as_ref()
                .map(|s| s.query.clone())
                .unwrap_or_default(),
            ActiveTextTarget::ClipboardSearch => self
                .clipboard
                .as_ref()
                .map(|c| c.search_query.clone())
                .unwrap_or_default(),
            ActiveTextTarget::NoteBody => self
                .notes
                .as_ref()
                .and_then(|n| n.active_note().map(|e| e.body.clone()))
                .unwrap_or_default(),
            ActiveTextTarget::NoteSearch => self
                .notes
                .as_ref()
                .map(|n| n.search_query.clone())
                .unwrap_or_default(),
            ActiveTextTarget::LauncherSearch => self
                .launcher
                .as_ref()
                .map(|l| l.search_query.clone())
                .unwrap_or_default(),
            ActiveTextTarget::TaskDraft => self
                .tasks
                .as_ref()
                .map(|t| t.draft_title.clone())
                .unwrap_or_default(),
            ActiveTextTarget::TaskEdit(_) => self
                .tasks
                .as_ref()
                .map(|t| t.editing_task_text.clone())
                .unwrap_or_default(),
            ActiveTextTarget::TaskDue => self
                .tasks
                .as_ref()
                .and_then(|t| t.draft_due_hhmm.clone())
                .unwrap_or_default(),
            ActiveTextTarget::CalendarDraft => self
                .calendar
                .as_ref()
                .map(|c| c.draft_title.clone())
                .unwrap_or_default(),
            ActiveTextTarget::CalendarTime => self
                .calendar
                .as_ref()
                .map(|c| c.draft_time.clone())
                .unwrap_or_default(),
            ActiveTextTarget::CalcExpr => self
                .calculator
                .as_ref()
                .map(|c| c.expr.clone())
                .unwrap_or_default(),
            ActiveTextTarget::ClockSearch => self
                .world_clock
                .as_ref()
                .map(|w| w.search_query.clone())
                .unwrap_or_default(),
            ActiveTextTarget::TranslatorSource => self
                .translator
                .as_ref()
                .map(|t| t.source_text.clone())
                .unwrap_or_default(),
            ActiveTextTarget::NotifSearch => self.notif_center.search_query.clone(),
            ActiveTextTarget::ColorHex => self
                .color_picker
                .as_ref()
                .map(|c| c.hex_input.clone())
                .unwrap_or_default(),
            ActiveTextTarget::ColorRgb => self
                .color_picker
                .as_ref()
                .map(|c| c.rgb_input.clone())
                .unwrap_or_default(),
        }
    }

    fn write_back_target_string(&mut self, target: ActiveTextTarget, val: String, cfg: &HubConfig) {
        match target {
            ActiveTextTarget::SearchQuery => {
                self.search_mut().query = val;
                self.refresh_search(cfg);
            }
            ActiveTextTarget::ClipboardSearch => {
                self.clipboard_mut().search_query = val;
            }
            ActiveTextTarget::NoteBody => {
                self.notes_mut().set_active_body(val);
                self.last_user_note_edit_at = Some(std::time::Instant::now());
                self.user_editing_note_id = self.notes.as_ref().and_then(|n| n.selected_id);
            }
            ActiveTextTarget::NoteSearch => {
                self.notes_mut().search_query = val;
            }
            ActiveTextTarget::LauncherSearch => {
                self.launcher_mut().search_query = val;
            }
            ActiveTextTarget::TaskDraft => {
                self.tasks_mut().draft_title = val;
            }
            ActiveTextTarget::TaskEdit(_) => {
                self.tasks_mut().editing_task_text = val;
            }
            ActiveTextTarget::TaskDue => {
                let tm = self.tasks_mut();
                let t = val.trim().to_string();
                tm.draft_due_hhmm = if t.is_empty() { None } else { Some(t) };
            }
            ActiveTextTarget::CalendarDraft => {
                self.calendar_mut().draft_title = val;
            }
            ActiveTextTarget::CalendarTime => {
                self.calendar_mut().draft_time = val;
            }
            ActiveTextTarget::CalcExpr => {
                let c = self.calculator_mut();
                c.expr = val;
                c.preview_eval();
            }
            ActiveTextTarget::ClockSearch => {
                self.world_clock_mut().search_query = val;
            }
            ActiveTextTarget::TranslatorSource => {
                self.translator_mut().source_text = val;
            }
            ActiveTextTarget::NotifSearch => {
                self.notif_center.search_query = val;
            }
            ActiveTextTarget::ColorHex => {
                let cp = self.color_picker_mut();
                cp.hex_input = val;
                let _ = cp.apply_hex_input();
            }
            ActiveTextTarget::ColorRgb => {
                let cp = self.color_picker_mut();
                cp.rgb_input = val;
                let _ = cp.apply_rgb_input();
            }
        }
    }

    pub fn focus_text_target(&mut self, target: ActiveTextTarget) {
        let switched = self.text_focus != Some(target) || self.editor_synced_target != Some(target);
        self.text_focus = Some(target);
        self.editor_synced_target = Some(target);
        let cur = self.active_text_string(target);
        if switched {
            self.active_editor = TextEditState::new(&cur, target.is_multiline(), target.max_len());
        } else {
            self.active_editor
                .sync_external(&cur, target.max_len(), target.is_multiline());
        }
    }

    pub fn sync_editor_from_model(&mut self) {
        if let Some(target) = self.text_focus {
            let cur = self.active_text_string(target);
            if self.editor_synced_target != Some(target) {
                self.active_editor =
                    TextEditState::new(&cur, target.is_multiline(), target.max_len());
                self.editor_synced_target = Some(target);
            } else {
                self.active_editor
                    .sync_external(&cur, target.max_len(), target.is_multiline());
            }
        }
    }

    pub fn clear_text_focus(&mut self) {
        self.text_focus = None;
        self.editor_synced_target = None;
        self.active_editor.clear_ime();
        self.active_editor.anchor = self.active_editor.cursor;
    }

    pub fn has_active_user_note_edit(&self, note_id: u64) -> bool {
        if self.active_tool != Some(ToolId::Notes) {
            return false;
        }
        if self.is_ime_composing() && self.notes.as_ref().and_then(|n| n.selected_id) == Some(note_id) {
            return true;
        }
        if self.text_focus == Some(ActiveTextTarget::NoteBody)
            && self.user_editing_note_id == Some(note_id)
        {
            if let Some(at) = self.last_user_note_edit_at {
                if at.elapsed() < std::time::Duration::from_secs(3) {
                    return true;
                }
            }
        }
        false
    }

    pub fn has_text_selection(&self) -> bool {
        self.text_focus.is_some() && self.active_editor.has_selection()
    }

    pub fn is_ime_composing(&self) -> bool {
        self.text_focus.is_some() && !self.active_editor.ime_comp.is_empty()
    }

    fn resolve_or_default_target(&self) -> Option<ActiveTextTarget> {
        self.text_focus.or_else(|| match self.active_tool {
            Some(ToolId::Search) => Some(ActiveTextTarget::SearchQuery),
            Some(ToolId::Notes) => Some(ActiveTextTarget::NoteBody),
            Some(ToolId::Calculator) => Some(ActiveTextTarget::CalcExpr),
            Some(ToolId::Translator) => Some(ActiveTextTarget::TranslatorSource),
            Some(ToolId::Tasks) => Some(ActiveTextTarget::TaskDraft),
            Some(ToolId::Calendar) => Some(ActiveTextTarget::CalendarDraft),
            Some(ToolId::Clipboard) => Some(ActiveTextTarget::ClipboardSearch),
            Some(ToolId::Launcher) => Some(ActiveTextTarget::LauncherSearch),
            Some(ToolId::WorldClock) => Some(ActiveTextTarget::ClockSearch),
            Some(ToolId::NotifCenter) => Some(ActiveTextTarget::NotifSearch),
            _ => None,
        })
    }

    pub fn set_ime_composition(&mut self, comp: String, cursor_chars: usize) -> bool {
        let Some(target) = self.resolve_or_default_target() else {
            return false;
        };
        self.focus_text_target(target);
        self.active_editor.set_ime_composition(comp, cursor_chars);
        true
    }

    pub fn commit_ime_result(&mut self, result: &str, cfg: &HubConfig) -> bool {
        let Some(target) = self.resolve_or_default_target() else {
            return false;
        };
        self.focus_text_target(target);
        if self.active_editor.commit_ime_result(result) {
            let txt = self.active_editor.text.clone();
            self.write_back_target_string(target, txt, cfg);
            true
        } else {
            false
        }
    }

    pub fn clear_ime(&mut self) {
        self.active_editor.clear_ime();
    }

    pub fn handle_key_command(&mut self, vk: u32, shift: bool, ctrl: bool, cfg: &HubConfig) -> bool {
        let Some(target) = self.resolve_or_default_target() else {
            return false;
        };
        if self.text_focus != Some(target) {
            self.focus_text_target(target);
        } else {
            self.sync_editor_from_model();
        }
        let mut text_changed = false;
        let mut ui_changed = true;
        match vk {
            0x08 => text_changed = self.active_editor.backspace(ctrl),       // VK_BACK
            0x2E => text_changed = self.active_editor.delete_forward(ctrl),  // VK_DELETE
            0x25 => self.active_editor.move_left(shift, ctrl),               // VK_LEFT
            0x27 => self.active_editor.move_right(shift, ctrl),              // VK_RIGHT
            0x26 => self.active_editor.move_up(shift),                       // VK_UP
            0x28 => self.active_editor.move_down(shift),                     // VK_DOWN
            0x24 => self.active_editor.move_home(shift),                     // VK_HOME
            0x23 => self.active_editor.move_end(shift),                      // VK_END
            0x41 if ctrl => self.active_editor.select_all(),                 // Ctrl+A
            0x43 if ctrl => {                                                // Ctrl+C
                let _ = self.active_editor.copy();
                if self.active_editor.selected_text().is_none() && target == ActiveTextTarget::NoteBody {
                    self.notes_mut().copy_active();
                } else if self.active_editor.selected_text().is_none() && target == ActiveTextTarget::CalcExpr {
                    let _ = self.calculator_mut().copy_result();
                }
            }
            0x58 if ctrl => text_changed = self.active_editor.cut(),         // Ctrl+X
            0x56 if ctrl => text_changed = self.active_editor.paste(),       // Ctrl+V
            0x5A if ctrl => {                                                // Ctrl+Z / Ctrl+Shift+Z
                text_changed = if shift {
                    self.active_editor.redo()
                } else {
                    self.active_editor.undo()
                };
            }
            0x59 if ctrl => text_changed = self.active_editor.redo(),        // Ctrl+Y
            _ => ui_changed = false,
        }
        if text_changed {
            let txt = self.active_editor.text.clone();
            self.write_back_target_string(target, txt, cfg);
        }
        ui_changed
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
        if ch.is_control() && ch != '\r' && ch != '\n' && ch != '\t' {
            return false;
        }
        let Some(target) = self.resolve_or_default_target() else {
            return false;
        };
        if self.text_focus != Some(target) {
            self.focus_text_target(target);
        } else {
            self.sync_editor_from_model();
        }
        if ch == '\r' || ch == '\n' {
            match target {
                ActiveTextTarget::NoteBody => {
                    if self.active_editor.insert_char('\n') {
                        let txt = self.active_editor.text.clone();
                        self.write_back_target_string(target, txt, cfg);
                        return true;
                    }
                    return false;
                }
                ActiveTextTarget::TaskDraft | ActiveTextTarget::TaskDue => {
                    self.tasks_mut().commit_draft();
                    self.focus_text_target(ActiveTextTarget::TaskDraft);
                    return true;
                }
                ActiveTextTarget::TaskEdit(_) => {
                    let _ = self.tasks_mut().commit_edit_task();
                    self.focus_text_target(ActiveTextTarget::TaskDraft);
                    return true;
                }
                ActiveTextTarget::CalendarDraft | ActiveTextTarget::CalendarTime => {
                    let c = self.calendar_mut();
                    let (y, m, d) = (c.view_year, c.view_month, c.selected_day);
                    let tm = c.draft_time.clone();
                    let title = std::mem::take(&mut c.draft_title);
                    c.add_event(y, m, d, &tm, &title);
                    self.focus_text_target(ActiveTextTarget::CalendarDraft);
                    return true;
                }
                ActiveTextTarget::TranslatorSource => {
                    self.translator_mut()
                        .trigger_translate(cfg.translator_online_allowed, bus);
                    return true;
                }
                ActiveTextTarget::CalcExpr => {
                    self.calculator_mut().commit_eval();
                    self.sync_editor_from_model();
                    return true;
                }
                ActiveTextTarget::ColorHex => {
                    let _ = self.color_picker_mut().apply_hex_input();
                    self.sync_editor_from_model();
                    return true;
                }
                ActiveTextTarget::ColorRgb => {
                    let _ = self.color_picker_mut().apply_rgb_input();
                    self.sync_editor_from_model();
                    return true;
                }
                _ => return false,
            }
        }
        if target == ActiveTextTarget::CalcExpr {
            if ch == '=' {
                self.calculator_mut().commit_eval();
                self.sync_editor_from_model();
                return true;
            }
            if !matches!(
                ch,
                '0'..='9' | '.' | '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | 'a'..='z' | 'A'..='Z' | ' '
            ) {
                return false;
            }
        }
        if self.active_editor.insert_char(ch) {
            let txt = self.active_editor.text.clone();
            self.write_back_target_string(target, txt, cfg);
            return true;
        }
        false
    }

    pub fn handle_backspace(&mut self) -> bool {
        let cfg = HubConfig::default();
        self.handle_key_command(0x08, false, false, &cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_nav_state_machine_never_sticks_in_transitions() {
        let cfg = HubConfig::default();
        let mut hub = ProductivityHub::default();
        assert_eq!(hub.nav_state, HubNavState::HubReady);

        hub.open_tool(ToolId::Calculator, Some((10.0, 10.0, 80.0, 50.0)), &cfg);
        assert_eq!(hub.nav_state, HubNavState::OpeningTool(ToolId::Calculator));
        assert!(!hub.tick_nav_state_machine(0.3, false));
        assert!(hub.tick_nav_state_machine(1.0, true));
        assert_eq!(hub.nav_state, HubNavState::ToolActive(ToolId::Calculator));

        // Interrupt with close -> RestoringHub -> settles cleanly to HubReady
        hub.close_tool();
        assert_eq!(hub.active_tool, None);
        assert_eq!(hub.nav_state, HubNavState::RestoringHub);
        assert!(hub.tick_nav_state_machine(0.0, true));
        assert_eq!(hub.nav_state, HubNavState::HubReady);

        // Watchdog guarantees OpeningTool / RestoringHub never stick even if spring fails to settle
        hub.open_tool(ToolId::ColorPicker, None, &cfg);
        hub.color_picker_mut().picking = true;
        hub.nav_state_since = std::time::Instant::now() - std::time::Duration::from_millis(600);
        assert!(hub.tick_nav_state_machine(0.2, false));
        assert_eq!(hub.nav_state, HubNavState::ToolActive(ToolId::ColorPicker));

        hub.close_tool();
        assert!(!hub.color_picker.as_ref().unwrap().picking);
        hub.nav_state_since = std::time::Instant::now() - std::time::Duration::from_millis(600);
        assert!(hub.tick_nav_state_machine(0.5, false));
        assert_eq!(hub.nav_state, HubNavState::HubReady);

        // Repeated idempotent close_tool_immediate calls must never corrupt HubReady state
        hub.close_tool_immediate();
        hub.close_tool_immediate();
        assert_eq!(hub.active_tool, None);
        assert_eq!(hub.nav_state, HubNavState::HubReady);
    }

    #[test]
    fn collapse_persistence_policies_smart_resume_and_return_to_hub() {
        let cfg = HubConfig::default();
        let mut hub = ProductivityHub::default();

        // 1. Smart preserves persistent tool (Calculator input) across collapse
        hub.open_tool(ToolId::Calculator, None, &cfg);
        hub.calculator_mut().push_token("7");
        assert!(!hub.handle_island_collapse(ProductivityToolPersistence::Smart));
        assert_eq!(hub.active_tool, Some(ToolId::Calculator));
        assert_eq!(hub.nav_state, HubNavState::ToolActive(ToolId::Calculator));
        assert!(hub.calculator.as_ref().unwrap().expr.contains('7'));

        // 2. Smart cancels active ColorPicker screen sampling and closes temporary capture cleanly
        hub.open_tool(ToolId::ColorPicker, None, &cfg);
        hub.color_picker_mut().picking = true;
        assert!(hub.handle_island_collapse(ProductivityToolPersistence::Smart));
        assert_eq!(hub.active_tool, None);
        assert_eq!(hub.nav_state, HubNavState::HubReady);
        assert!(!hub.color_picker.as_ref().unwrap().picking);

        // 3. ResumeLast preserves even ColorPicker session while stopping desktop sampling
        hub.open_tool(ToolId::ColorPicker, None, &cfg);
        hub.color_picker_mut().picking = true;
        assert!(!hub.handle_island_collapse(ProductivityToolPersistence::ResumeLast));
        assert_eq!(hub.active_tool, Some(ToolId::ColorPicker));
        assert_eq!(hub.nav_state, HubNavState::ToolActive(ToolId::ColorPicker));
        assert!(!hub.color_picker.as_ref().unwrap().picking);

        // 4. ReturnToHub closes persistent tools on collapse
        hub.open_tool(ToolId::Notes, None, &cfg);
        assert!(hub.handle_island_collapse(ProductivityToolPersistence::ReturnToHub));
        assert_eq!(hub.active_tool, None);
        assert_eq!(hub.nav_state, HubNavState::HubReady);
    }
}
