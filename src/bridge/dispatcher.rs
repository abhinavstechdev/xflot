use crate::activity::manager::ActivityManager;
use crate::activity::types::{ActivityKind, SysMonSample, TimerMode};
use crate::bridge::audit::AuditOutcome;
use crate::bridge::events::BridgeEventKind;
use crate::bridge::permissions::BridgePermission;
use crate::bridge::protocol::{
    validate_json_schema, BridgeError, BridgeRequest, BridgeResponse, ClientIdentity,
    ToolDescriptor,
};
use crate::bridge::sessions::{AgentApprovalRequest, AgentStatus};
use crate::bridge::widgets::CustomWidget;
use crate::bridge::{AiBridgeState, CustomAppearancePreset};
use crate::core::config::{
    BackgroundStyle, Config, GeometryStyle, GlassMaterialPreset, GlassQualityMode,
    HubLayoutMode, NavDisplayMode, Preset, TaskbarOperatingMode, TaskbarVisibilityMode, ToolId,
};
use crate::core::events::{SmartActivityEvent, SysNotifyKind};
use crate::modules::hub::clipboard::{read_text_from_clipboard, write_text_to_clipboard};
use crate::modules::hub::tasks::TaskPriority;
use crate::modules::media::{MediaCommandOutcome, MediaSessionInfo};
use crate::modules::productivity::{FocusEngine, FocusPreset, FocusRoutine, RoutineStage};
use crate::modules::quick_controls::{
    get_brightness_pct, get_volume_state, set_brightness_pct, set_mute, set_volume,
};
use crate::modules::taskbar::{activate_or_toggle_window, TaskbarAppItem, TaskbarState};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

/// Abstraction over `App` (or a headless test harness) so the centralized dispatcher
/// operates directly on the single authoritative application state.
pub trait BridgeHostContext {
    fn cfg(&self) -> &Config;
    fn cfg_mut(&mut self) -> &mut Config;
    fn activity(&self) -> &ActivityManager;
    fn activity_mut(&mut self) -> &mut ActivityManager;
    fn focus(&self) -> &FocusEngine;
    fn focus_mut(&mut self) -> &mut FocusEngine;
    fn bridge(&self) -> &AiBridgeState;
    fn bridge_mut(&mut self) -> &mut AiBridgeState;

    fn notify_config_changed(&mut self, persist: bool);
    fn notify_appearance_changed(&mut self, persist: bool);
    fn notify_focus_changed(&mut self);
    fn notify_ui_dirty(&mut self);

    fn push_notification_event(&mut self, ev: SmartActivityEvent);
    fn cancel_notification_key(&mut self, coalesce_key: &str) -> bool;
    fn dismiss_active_notification(&mut self) -> bool;

    fn sample_system(&mut self, want_processes: bool) -> SysMonSample;
    fn current_brightness_pct(&self) -> u8;
    fn set_current_brightness_pct(&mut self, pct: u8);

    fn media_get_sessions(&self) -> Vec<MediaSessionInfo>;
    fn media_select_session(&self, key: &str) -> Result<MediaSessionInfo, String>;
    fn media_play(&self, key: Option<&str>) -> MediaCommandOutcome;
    fn media_pause(&self, key: Option<&str>) -> MediaCommandOutcome;
    fn media_next(&self, key: Option<&str>) -> MediaCommandOutcome;
    fn media_previous(&self, key: Option<&str>) -> MediaCommandOutcome;
    fn media_seek(&self, key: Option<&str>, pos_ms: u64) -> MediaCommandOutcome;

    fn stage_shelf_paths(&mut self, paths: &[String]) -> usize;
    fn remove_shelf_item(&mut self, id: u64) -> bool;
    fn pin_shelf_item(&mut self, id: u64) -> bool;
    fn clear_shelf(&mut self);

    fn taskbar_state(&mut self) -> &mut TaskbarState;
    fn sync_taskbar(&mut self);
    fn translate_text(&mut self, text: &str, lang_code: Option<&str>) -> Result<Value, String>;
    fn open_settings_window(&mut self, category: Option<&str>);
    fn request_graceful_shutdown(&mut self);
}

struct ToolSpec {
    name: &'static str,
    category: &'static str,
    description: &'static str,
    perm: BridgePermission,
    sensitive: bool,
    destructive: bool,
    schema: fn() -> Value,
}

fn empty_obj_schema() -> Value {
    json!({"type": "object", "properties": {}})
}

fn id_only_schema() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": { "id": { "type": "integer", "minimum": 1 } }
    })
}

fn str_id_schema() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": { "id": { "type": "string", "minLength": 1, "maxLength": 64 } }
    })
}

fn session_id_schema() -> Value {
    json!({
        "type": "object",
        "required": ["session_id"],
        "properties": { "session_id": { "type": "string", "minLength": 1, "maxLength": 96 } }
    })
}

fn opt_session_key_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "session_key": { "type": "string", "maxLength": 160 } }
    })
}

const TOOL_SPECS: &[ToolSpec] = &[
    // --- Bridge / State / Events ---
    ToolSpec {
        name: "state.get",
        category: "bridge",
        description: "Read authoritative xflot island state, active modules, focus summary, media summary, and counts.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "bridge.status",
        category: "bridge",
        description: "Get AI Bridge runtime status, IPC pipe availability, client count, and tool count.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "bridge.audit",
        category: "bridge",
        description: "Read bounded recent AI Bridge audit log entries.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({"type": "object", "properties": {"limit": {"type": "integer", "minimum": 1, "maximum": 200}}}),
    },
    ToolSpec {
        name: "bridge.disconnect",
        category: "bridge",
        description: "Disconnect this client's active agent sessions safely.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "events.poll",
        category: "bridge",
        description: "Poll recent internal synchronization events since a sequence cursor.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({"type": "object", "properties": {"since_seq": {"type": "integer", "minimum": 0}, "limit": {"type": "integer", "minimum": 1, "maximum": 200}}}),
    },
    // --- Notes ---
    ToolSpec {
        name: "notes.list",
        category: "notes",
        description: "List all notes with optional folder or tag filtering.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({"type": "object", "properties": {"folder": {"type": "string"}, "tag": {"type": "string"}}}),
    },
    ToolSpec {
        name: "notes.get",
        category: "notes",
        description: "Get a single note by id including full Markdown body, tags, folder, and revision.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: id_only_schema,
    },
    ToolSpec {
        name: "notes.create",
        category: "notes",
        description: "Create a new persistent Markdown note without opening the Notes UI.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["content"],
            "properties": {
                "title": {"type": "string", "maxLength": 120},
                "content": {"type": "string", "maxLength": 32768},
                "tags": {"type": "array", "items": {"type": "string"}},
                "folder": {"type": "string", "maxLength": 96},
                "pinned": {"type": "boolean"},
                "select": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "notes.update",
        category: "notes",
        description: "Update an existing note safely, protecting active unsaved user edits and optional expected_revision.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "title": {"type": "string", "maxLength": 120},
                "content": {"type": "string", "maxLength": 32768},
                "tags": {"type": "array", "items": {"type": "string"}},
                "folder": {"type": "string", "maxLength": 96},
                "pinned": {"type": "boolean"},
                "expected_revision": {"type": "integer", "minimum": 1},
                "force": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "notes.delete",
        category: "notes",
        description: "Delete a note by id (destructive; protects notes currently being edited by the user).",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: true,
        schema: id_only_schema,
    },
    ToolSpec {
        name: "notes.search",
        category: "notes",
        description: "Search notes by keyword, tag, or folder.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "tag": {"type": "string"},
                "folder": {"type": "string"}
            }
        }),
    },
    ToolSpec {
        name: "notes.append",
        category: "notes",
        description: "Append Markdown text to an existing note without overwriting earlier content.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id", "text"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "text": {"type": "string", "minLength": 1, "maxLength": 16384},
                "newline": {"type": "boolean"},
                "expected_revision": {"type": "integer", "minimum": 1},
                "force": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "notes.organize",
        category: "notes",
        description: "Organize a note's folder, tags, and pinned state.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "folder": {"type": "string", "maxLength": 96},
                "add_tags": {"type": "array", "items": {"type": "string"}},
                "remove_tags": {"type": "array", "items": {"type": "string"}},
                "pinned": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "notes.export",
        category: "notes",
        description: "Export a note to Markdown or JSON in Documents/xflot_notes.",
        perm: BridgePermission::ManageNotes,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "format": {"type": "string", "enum": ["markdown", "md", "json"]}
            }
        }),
    },
    // --- Tasks ---
    ToolSpec {
        name: "tasks.list",
        category: "tasks",
        description: "List tasks and projects, optionally filtered by project or completion status.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "completed": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "tasks.create",
        category: "tasks",
        description: "Create a structured task with optional priority, project, subtasks, due date, and reminder time.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": {"type": "string", "minLength": 1, "maxLength": 200},
                "priority": {"type": "string", "enum": ["high", "medium", "low"]},
                "project": {"type": "string", "maxLength": 64},
                "due_date": {"type": "string", "maxLength": 32},
                "due_hhmm": {"type": "string", "maxLength": 8},
                "subtasks": {"type": "array", "items": {"type": "string"}}
            }
        }),
    },
    ToolSpec {
        name: "tasks.update",
        category: "tasks",
        description: "Update a task's title, priority, project, due date/time, completion, or subtasks.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "title": {"type": "string", "minLength": 1, "maxLength": 200},
                "priority": {"type": "string", "enum": ["high", "medium", "low"]},
                "project": {"type": "string"},
                "due_date": {"type": "string"},
                "due_hhmm": {"type": "string"},
                "completed": {"type": "boolean"},
                "add_subtask": {"type": "string"}
            }
        }),
    },
    ToolSpec {
        name: "tasks.complete",
        category: "tasks",
        description: "Mark a task completed (or uncompleted) and update Productivity Hub counters.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "completed": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "tasks.delete",
        category: "tasks",
        description: "Delete a task by id (destructive).",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: true,
        schema: id_only_schema,
    },
    ToolSpec {
        name: "tasks.reorder",
        category: "tasks",
        description: "Reorder tasks using an ordered array of task ids.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["ids"],
            "properties": {
                "ids": {"type": "array", "minItems": 1, "items": {"type": "integer", "minimum": 1}}
            }
        }),
    },
    ToolSpec {
        name: "tasks.create_project",
        category: "tasks",
        description: "Create a named task project group.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["name"],
            "properties": { "name": {"type": "string", "minLength": 1, "maxLength": 64} }
        }),
    },
    ToolSpec {
        name: "tasks.set_priority",
        category: "tasks",
        description: "Set a task's priority (high, medium, low).",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id", "priority"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "priority": {"type": "string", "enum": ["high", "medium", "low"]}
            }
        }),
    },
    ToolSpec {
        name: "tasks.set_due_date",
        category: "tasks",
        description: "Set a task's due date (YYYY-MM-DD) and/or reminder time (HH:MM).",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "due_date": {"type": "string"},
                "due_hhmm": {"type": "string"}
            }
        }),
    },
    // --- Focus ---
    ToolSpec {
        name: "focus.get_state",
        category: "focus",
        description: "Read authoritative FocusEngine state, remaining seconds, active routine stage, presets, and routines.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "focus.start",
        category: "focus",
        description: "Start a focus session, break, preset, or multi-stage routine using the authoritative FocusEngine.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "minutes": {"type": "integer", "minimum": 1, "maximum": 180},
                "mode": {"type": "string", "enum": ["focus", "short_break", "long_break"]},
                "preset_id": {"type": "string"},
                "routine_id": {"type": "string"},
                "task_id": {"type": "integer", "minimum": 1},
                "note_id": {"type": "integer", "minimum": 1}
            }
        }),
    },
    ToolSpec {
        name: "focus.pause",
        category: "focus",
        description: "Pause the running focus timer.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "focus.resume",
        category: "focus",
        description: "Resume a paused focus timer.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "focus.reset",
        category: "focus",
        description: "Reset the focus timer back to Idle.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "focus.stop",
        category: "focus",
        description: "Stop the active focus session or routine and clear task/note links.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "focus.create_preset",
        category: "focus",
        description: "Create a custom focus duration/break/goal preset.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["name", "focus_minutes"],
            "properties": {
                "id": {"type": "string"},
                "name": {"type": "string", "minLength": 1, "maxLength": 64},
                "focus_minutes": {"type": "integer", "minimum": 1, "maximum": 180},
                "short_break_minutes": {"type": "integer", "minimum": 1, "maximum": 60},
                "long_break_minutes": {"type": "integer", "minimum": 1, "maximum": 90},
                "sessions_per_cycle": {"type": "integer", "minimum": 1, "maximum": 12},
                "daily_goal_minutes": {"type": "integer", "minimum": 5, "maximum": 720},
                "auto_start_breaks": {"type": "boolean"},
                "enable_dnd": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "focus.update_preset",
        category: "focus",
        description: "Update an existing focus preset or active focus configuration.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "string", "minLength": 1},
                "name": {"type": "string"},
                "focus_minutes": {"type": "integer", "minimum": 1, "maximum": 180},
                "short_break_minutes": {"type": "integer", "minimum": 1, "maximum": 60},
                "long_break_minutes": {"type": "integer", "minimum": 1, "maximum": 90},
                "sessions_per_cycle": {"type": "integer", "minimum": 1, "maximum": 12},
                "daily_goal_minutes": {"type": "integer", "minimum": 5, "maximum": 720},
                "auto_start_breaks": {"type": "boolean"},
                "enable_dnd": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "focus.create_routine",
        category: "focus",
        description: "Create a multi-stage focus routine optionally linked to a task and note, and optionally start it immediately.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["name", "stages"],
            "properties": {
                "id": {"type": "string"},
                "name": {"type": "string", "minLength": 1, "maxLength": 80},
                "task_id": {"type": "integer", "minimum": 1},
                "note_id": {"type": "integer", "minimum": 1},
                "auto_advance": {"type": "boolean"},
                "enable_dnd": {"type": "boolean"},
                "start_now": {"type": "boolean"},
                "stages": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 24,
                    "items": {
                        "type": "object",
                        "required": ["minutes"],
                        "properties": {
                            "label": {"type": "string"},
                            "mode": {"type": "string", "enum": ["focus", "short_break", "long_break"]},
                            "minutes": {"type": "integer", "minimum": 1, "maximum": 180}
                        }
                    }
                }
            }
        }),
    },
    ToolSpec {
        name: "focus.get_statistics",
        category: "focus",
        description: "Read daily focus statistics, goal progress, and recent completed focus records.",
        perm: BridgePermission::ControlTimers,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    // --- Media ---
    ToolSpec {
        name: "media.get_sessions",
        category: "media",
        description: "List active Windows GSMTC media sessions and their exact transport capabilities.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "media.get_state",
        category: "media",
        description: "Read the current selected media session state and audio volume/mute state.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "media.select_session",
        category: "media",
        description: "Select a specific Windows GSMTC media session by key.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["session_key"],
            "properties": { "session_key": {"type": "string", "minLength": 1} }
        }),
    },
    ToolSpec {
        name: "media.play",
        category: "media",
        description: "Request playback start on the selected or specified media session and return confirmed GSMTC state.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: opt_session_key_schema,
    },
    ToolSpec {
        name: "media.pause",
        category: "media",
        description: "Request playback pause on the selected or specified media session and return confirmed GSMTC state.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: opt_session_key_schema,
    },
    ToolSpec {
        name: "media.next",
        category: "media",
        description: "Skip to the next track if supported by the media session capabilities.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: opt_session_key_schema,
    },
    ToolSpec {
        name: "media.previous",
        category: "media",
        description: "Skip to the previous track if supported by the media session capabilities.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: opt_session_key_schema,
    },
    ToolSpec {
        name: "media.seek",
        category: "media",
        description: "Seek playback position in milliseconds if supported by the media session.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["position_ms"],
            "properties": {
                "session_key": {"type": "string"},
                "position_ms": {"type": "integer", "minimum": 0}
            }
        }),
    },
    ToolSpec {
        name: "media.set_volume",
        category: "media",
        description: "Set system audio output volume percentage (0-100) and report confirmed endpoint state.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["percent"],
            "properties": { "percent": {"type": "number", "minimum": 0, "maximum": 100} }
        }),
    },
    ToolSpec {
        name: "media.mute",
        category: "media",
        description: "Mute, unmute, or toggle system audio output and report confirmed mute state.",
        perm: BridgePermission::ControlMedia,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": { "muted": {"type": "boolean"} }
        }),
    },
    // --- System Integration ---
    ToolSpec {
        name: "system.get_overview",
        category: "system",
        description: "Read CPU, GPU, RAM, Disk, Network, Battery, and Uptime from xflot's SysMonSampler without waking sleeping dGPUs.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_cpu",
        category: "system",
        description: "Read CPU usage percentage, cores, frequency, and temperature.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_gpu",
        category: "system",
        description: "Read GPU adapters, utilization, VRAM, and temperature without waking sleeping dedicated GPUs.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_ram",
        category: "system",
        description: "Read RAM usage, available GB, and total GB.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_disk",
        category: "system",
        description: "Read mounted drives, capacity, active percentage, and disk throughput.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_network",
        category: "system",
        description: "Read network download/upload throughput in KB/s and active adapter label.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_battery",
        category: "system",
        description: "Read battery percentage, AC status, charging state, power mode, and remaining time.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_processes",
        category: "system",
        description: "Read top running processes by resource usage.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_uptime",
        category: "system",
        description: "Read Windows system uptime in seconds.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.get_hardware",
        category: "system",
        description: "Read CPU, GPU, RAM, and drive hardware inventory.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "system.set_volume",
        category: "system",
        description: "Permission-controlled system master volume adjustment (0-100) and optional mute state.",
        perm: BridgePermission::ModifySystemSettings,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "percent": {"type": "number", "minimum": 0, "maximum": 100},
                "muted": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "system.set_brightness",
        category: "system",
        description: "Permission-controlled display brightness adjustment (0-100) via Windows LCD/DDC-CI APIs.",
        perm: BridgePermission::ModifySystemSettings,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["percent"],
            "properties": { "percent": {"type": "integer", "minimum": 0, "maximum": 100} }
        }),
    },
    ToolSpec {
        name: "system.open_settings",
        category: "system",
        description: "Open and focus the xflot Settings window, optionally switching to a specific tab.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": { "category": {"type": "string"} }
        }),
    },
    // --- Appearance ---
    ToolSpec {
        name: "appearance.get",
        category: "appearance",
        description: "Read current Island/Taskbar glass material, geometry, dimensions, auto-hide, Edge Peek, and undo depth.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "appearance.update",
        category: "appearance",
        description: "Validate and apply Island, Liquid Glass, Navigation, Taskbar, Auto-Hide, or Edge Peek settings.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "preview": {"type": "boolean"},
                "target": {"type": "string", "enum": ["island", "taskbar", "both"]},
                "dormant_width": {"type": "number", "minimum": 60, "maximum": 260},
                "dormant_height": {"type": "number", "minimum": 14, "maximum": 44},
                "compact_width": {"type": "number", "minimum": 160, "maximum": 420},
                "compact_height": {"type": "number", "minimum": 26, "maximum": 56},
                "expanded_width": {"type": "number", "minimum": 360, "maximum": 680},
                "expanded_height": {"type": "number", "minimum": 120, "maximum": 420},
                "offset_x": {"type": "number", "minimum": -600, "maximum": 600},
                "offset_y": {"type": "number", "minimum": 0, "maximum": 200},
                "corner_curvature": {"type": "number", "minimum": 0.2, "maximum": 38.0},
                "opacity": {"type": "number", "minimum": 0.2, "maximum": 1.0},
                "transparency": {"type": "number", "minimum": 0.05, "maximum": 0.95},
                "blur_radius": {"type": "number", "minimum": 0.0, "maximum": 40.0},
                "refraction_intensity": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                "reflection_intensity": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                "specular_intensity": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                "chromatic_dispersion": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                "tint_strength": {"type": "number", "minimum": 0.0, "maximum": 1.0},
                "tint_color": {"type": "array", "minItems": 3, "maxItems": 3, "items": {"type": "integer", "minimum": 0, "maximum": 255}},
                "accent_color": {"type": "array", "minItems": 3, "maxItems": 3, "items": {"type": "integer", "minimum": 0, "maximum": 255}},
                "animation_speed": {"type": "number", "minimum": 0.4, "maximum": 2.2},
                "glass_quality": {"type": "string", "enum": ["eco", "balanced", "ultra", "auto"]},
                "geometry_style": {"type": "string", "enum": ["edge_connected", "floating"]},
                "nav_display_mode": {"type": "string", "enum": ["icons_only", "icons_and_text"]},
                "auto_hide_enabled": {"type": "boolean"},
                "peek_visible": {"type": "boolean"},
                "peek_width": {"type": "number", "minimum": 40, "maximum": 180},
                "peek_height": {"type": "number", "minimum": 4, "maximum": 14},
                "taskbar_mode": {"type": "string", "enum": ["disabled", "companion", "replacement"]},
                "taskbar_visibility": {"type": "string", "enum": ["always_visible", "auto_hide", "intelligent_hide", "fullscreen_hide"]}
            }
        }),
    },
    ToolSpec {
        name: "appearance.preview",
        category: "appearance",
        description: "Preview appearance settings temporarily without writing to disk; revert via appearance.restore.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({"type": "object"}),
    },
    ToolSpec {
        name: "appearance.create_preset",
        category: "appearance",
        description: "Save a named custom appearance preset.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": 64},
                "patch": {"type": "object"}
            }
        }),
    },
    ToolSpec {
        name: "appearance.apply_preset",
        category: "appearance",
        description: "Apply a built-in Glass/Island preset (e.g. 'Clear Liquid Glass', 'Dark Liquid Glass', 'Frosted Glass', 'Crystal Glass', 'Pure Black') or a custom preset.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["preset"],
            "properties": {
                "preset": {"type": "string", "minLength": 1, "maxLength": 64},
                "target": {"type": "string", "enum": ["island", "taskbar", "both"]}
            }
        }),
    },
    ToolSpec {
        name: "appearance.restore",
        category: "appearance",
        description: "Undo the last appearance change, cancel active preview, or restore default settings.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "mode": {"type": "string", "enum": ["undo", "cancel_preview", "defaults"]}
            }
        }),
    },
    // --- Custom Widgets ---
    ToolSpec {
        name: "widgets.create",
        category: "widgets",
        description: "Create a declarative custom widget rendered natively with xflot Liquid Glass.",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id", "title", "root"],
            "properties": {
                "id": {"type": "string", "minLength": 1, "maxLength": 48},
                "title": {"type": "string", "minLength": 1, "maxLength": 64},
                "subtitle": {"type": "string", "maxLength": 120},
                "placement": {"type": "string", "enum": ["agents_tab", "compact_badge", "expanded_card"]},
                "persistent": {"type": "boolean"},
                "ttl_secs": {"type": "integer", "minimum": 5, "maximum": 86400},
                "visible": {"type": "boolean"},
                "priority": {"type": "integer", "minimum": 0, "maximum": 1000},
                "state": {"type": "object"},
                "root": {"type": "object"}
            }
        }),
    },
    ToolSpec {
        name: "widgets.update",
        category: "widgets",
        description: "Update an existing declarative widget's title, state tokens, visibility, or layout tree.",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "string", "minLength": 1, "maxLength": 48},
                "title": {"type": "string", "maxLength": 64},
                "subtitle": {"type": "string", "maxLength": 120},
                "visible": {"type": "boolean"},
                "priority": {"type": "integer"},
                "state": {"type": "object"},
                "root": {"type": "object"}
            }
        }),
    },
    ToolSpec {
        name: "widgets.delete",
        category: "widgets",
        description: "Delete a custom widget by id.",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: true,
        schema: str_id_schema,
    },
    ToolSpec {
        name: "widgets.list",
        category: "widgets",
        description: "List all active and persisted custom widgets.",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "widgets.show",
        category: "widgets",
        description: "Show a custom widget and optionally open the AI Agents/Widgets island tab.",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "string", "minLength": 1},
                "focus_island": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "widgets.hide",
        category: "widgets",
        description: "Hide a custom widget (suspends rendering immediately).",
        perm: BridgePermission::ManageWidgets,
        sensitive: false,
        destructive: false,
        schema: str_id_schema,
    },
    // --- Agents Live Activities ---
    ToolSpec {
        name: "agents.register",
        category: "agents",
        description: "Register an AI agent session for live Dynamic Island activity tracking.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["agent_name"],
            "properties": {
                "session_id": {"type": "string", "maxLength": 96},
                "agent_name": {"type": "string", "minLength": 1, "maxLength": 64},
                "project_name": {"type": "string", "maxLength": 64},
                "current_task": {"type": "string", "maxLength": 160},
                "current_stage": {"type": "string", "maxLength": 80},
                "supported_actions": {"type": "array", "items": {"type": "string"}}
            }
        }),
    },
    ToolSpec {
        name: "agents.update_activity",
        category: "agents",
        description: "Update an active AI agent session's status, task, stage, optional real progress_pct, ETA, steps, or approval request.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["session_id"],
            "properties": {
                "session_id": {"type": "string", "minLength": 1, "maxLength": 96},
                "status": {"type": "string", "enum": ["idle", "thinking", "researching", "coding", "building", "testing", "waiting_for_approval", "completed", "failed", "disconnected"]},
                "current_task": {"type": "string", "maxLength": 160},
                "current_stage": {"type": "string", "maxLength": 80},
                "progress_pct": {"type": "number", "minimum": 0, "maximum": 100},
                "eta_secs": {"type": "integer", "minimum": 0},
                "completed_steps": {"type": "array", "items": {"type": "string"}},
                "add_step": {"type": "string"},
                "approval_request": {
                    "type": "object",
                    "required": ["request_id", "title"],
                    "properties": {
                        "request_id": {"type": "string"},
                        "title": {"type": "string"},
                        "detail": {"type": "string"}
                    }
                },
                "supported_actions": {"type": "array", "items": {"type": "string"}}
            }
        }),
    },
    ToolSpec {
        name: "agents.complete_activity",
        category: "agents",
        description: "Mark an AI agent session as completed with an optional summary (auto-dismisses after configured duration).",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["session_id"],
            "properties": {
                "session_id": {"type": "string", "minLength": 1, "maxLength": 96},
                "summary": {"type": "string", "maxLength": 200},
                "progress_pct": {"type": "number", "minimum": 0, "maximum": 100}
            }
        }),
    },
    ToolSpec {
        name: "agents.fail_activity",
        category: "agents",
        description: "Mark an AI agent session as failed with an error message.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["session_id", "error"],
            "properties": {
                "session_id": {"type": "string", "minLength": 1, "maxLength": 96},
                "error": {"type": "string", "minLength": 1, "maxLength": 200}
            }
        }),
    },
    ToolSpec {
        name: "agents.unregister",
        category: "agents",
        description: "Unregister and remove an AI agent session cleanly.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: session_id_schema,
    },
    ToolSpec {
        name: "agents.list",
        category: "agents",
        description: "List all active and recent AI agent sessions.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "agents.heartbeat",
        category: "agents",
        description: "Refresh an AI agent session's heartbeat timestamp so it is not marked disconnected.",
        perm: BridgePermission::AgentActivities,
        sensitive: false,
        destructive: false,
        schema: session_id_schema,
    },
    // --- Notifications & Activities ---
    ToolSpec {
        name: "notifications.send",
        category: "notifications",
        description: "Send a notification into xflot's Smart Activity / Notification Engine (respects DND, fullscreen policy, grouping, and rate limits).",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": {"type": "string", "minLength": 1, "maxLength": 120},
                "subtitle": {"type": "string", "maxLength": 200},
                "coalesce_key": {"type": "string", "maxLength": 64},
                "app_name": {"type": "string", "maxLength": 48},
                "priority": {"type": "string", "enum": ["critical", "normal", "background"]},
                "duration_ms": {"type": "integer", "minimum": 700, "maximum": 15000},
                "progress": {"type": "number", "minimum": 0, "maximum": 1},
                "ongoing": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "notifications.update",
        category: "notifications",
        description: "Update an existing coalesced notification in-place.",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["coalesce_key", "title"],
            "properties": {
                "coalesce_key": {"type": "string", "minLength": 1, "maxLength": 64},
                "title": {"type": "string", "minLength": 1, "maxLength": 120},
                "subtitle": {"type": "string", "maxLength": 200},
                "progress": {"type": "number", "minimum": 0, "maximum": 1},
                "duration_ms": {"type": "integer", "minimum": 700, "maximum": 15000}
            }
        }),
    },
    ToolSpec {
        name: "notifications.dismiss",
        category: "notifications",
        description: "Dismiss the active notification or cancel by coalesce_key.",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": { "coalesce_key": {"type": "string"} }
        }),
    },
    ToolSpec {
        name: "notifications.list",
        category: "notifications",
        description: "List active, queued, and recent notification history entries.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "activities.create",
        category: "notifications",
        description: "Create an ongoing coalesced live activity pill (e.g. build, download, deploy).",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["key", "title"],
            "properties": {
                "key": {"type": "string", "minLength": 1, "maxLength": 64},
                "title": {"type": "string", "minLength": 1, "maxLength": 120},
                "subtitle": {"type": "string", "maxLength": 200},
                "progress": {"type": "number", "minimum": 0, "maximum": 1}
            }
        }),
    },
    ToolSpec {
        name: "activities.update",
        category: "notifications",
        description: "Update an ongoing live activity pill's progress and status.",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["key", "title"],
            "properties": {
                "key": {"type": "string", "minLength": 1, "maxLength": 64},
                "title": {"type": "string", "minLength": 1, "maxLength": 120},
                "subtitle": {"type": "string", "maxLength": 200},
                "progress": {"type": "number", "minimum": 0, "maximum": 1}
            }
        }),
    },
    ToolSpec {
        name: "activities.complete",
        category: "notifications",
        description: "Complete and clear an ongoing live activity pill.",
        perm: BridgePermission::SendNotifications,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["key"],
            "properties": {
                "key": {"type": "string", "minLength": 1, "maxLength": 64},
                "title": {"type": "string"},
                "subtitle": {"type": "string"}
            }
        }),
    },
    // --- Additional Implemented Modules ---
    ToolSpec {
        name: "calendar.list",
        category: "calendar",
        description: "List calendar events (optionally filtered by year/month/day).",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "year": {"type": "integer"},
                "month": {"type": "integer", "minimum": 1, "maximum": 12},
                "day": {"type": "integer", "minimum": 1, "maximum": 31}
            }
        }),
    },
    ToolSpec {
        name: "calendar.create",
        category: "calendar",
        description: "Create a persistent calendar event with reminder time.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["year", "month", "day", "time_hhmm", "title"],
            "properties": {
                "year": {"type": "integer", "minimum": 1970, "maximum": 2200},
                "month": {"type": "integer", "minimum": 1, "maximum": 12},
                "day": {"type": "integer", "minimum": 1, "maximum": 31},
                "time_hhmm": {"type": "string", "minLength": 4, "maxLength": 8},
                "title": {"type": "string", "minLength": 1, "maxLength": 120}
            }
        }),
    },
    ToolSpec {
        name: "calendar.delete",
        category: "calendar",
        description: "Delete a calendar event by id.",
        perm: BridgePermission::ManageTasks,
        sensitive: false,
        destructive: true,
        schema: id_only_schema,
    },
    ToolSpec {
        name: "calculator.evaluate",
        category: "calculator",
        description: "Evaluate a safe mathematical expression using xflot's recursive-descent Calculator.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["expression"],
            "properties": { "expression": {"type": "string", "minLength": 1, "maxLength": 96} }
        }),
    },
    ToolSpec {
        name: "calculator.history",
        category: "calculator",
        description: "Read recent calculator evaluations.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "clipboard.list",
        category: "clipboard",
        description: "Read xflot clipboard history entries (permission-controlled).",
        perm: BridgePermission::ReadClipboard,
        sensitive: true,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "clipboard.read_current",
        category: "clipboard",
        description: "Read current Windows clipboard text if foreground app is not in sensitive blocklist.",
        perm: BridgePermission::ReadClipboard,
        sensitive: true,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "clipboard.write",
        category: "clipboard",
        description: "Write text to the Windows clipboard and update clipboard history.",
        perm: BridgePermission::ReadClipboard,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["text"],
            "properties": { "text": {"type": "string", "minLength": 1, "maxLength": 16384} }
        }),
    },
    ToolSpec {
        name: "translator.translate",
        category: "translator",
        description: "Translate text using xflot's offline glossary (or online if translator_online_allowed is enabled).",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": {"type": "string", "minLength": 1, "maxLength": 160},
                "target_lang": {"type": "string", "enum": ["en", "es", "fr", "de", "hi", "ja", "zh", "zh-CN"]}
            }
        }),
    },
    ToolSpec {
        name: "world_clock.list",
        category: "world_clock",
        description: "Read local and configured Windows world clock snapshots.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "world_clock.toggle_zone",
        category: "world_clock",
        description: "Add or remove a Windows timezone key in World Clock.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["zone_key"],
            "properties": { "zone_key": {"type": "string", "minLength": 1, "maxLength": 96} }
        }),
    },
    ToolSpec {
        name: "color_picker.get",
        category: "color_picker",
        description: "Read current Color Picker value and saved color history.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "color_picker.set",
        category: "color_picker",
        description: "Set the Color Picker preview color by hex (#RRGGBB) or RGB.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["hex"],
            "properties": { "hex": {"type": "string", "minLength": 4, "maxLength": 9} }
        }),
    },
    ToolSpec {
        name: "launcher.list",
        category: "launcher",
        description: "List indexed Start Menu and custom shortcut applications in App Launcher.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({"type": "object", "properties": {"query": {"type": "string"}}}),
    },
    ToolSpec {
        name: "launcher.launch",
        category: "launcher",
        description: "Launch an approved application already registered in xflot's App Launcher (never executes arbitrary shell commands).",
        perm: BridgePermission::LaunchApps,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "name": {"type": "string"}
            }
        }),
    },
    ToolSpec {
        name: "file_tray.list",
        category: "file_tray",
        description: "List files currently staged in the xflot File Shelf.",
        perm: BridgePermission::AccessStagedFiles,
        sensitive: true,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "file_tray.stage",
        category: "file_tray",
        description: "Stage existing local file paths onto the xflot File Shelf.",
        perm: BridgePermission::AccessStagedFiles,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["paths"],
            "properties": { "paths": {"type": "array", "minItems": 1, "maxItems": 24, "items": {"type": "string"}} }
        }),
    },
    ToolSpec {
        name: "file_tray.remove",
        category: "file_tray",
        description: "Remove an item from the File Shelf by id.",
        perm: BridgePermission::AccessStagedFiles,
        sensitive: true,
        destructive: true,
        schema: id_only_schema,
    },
    ToolSpec {
        name: "taskbar.get_state",
        category: "taskbar",
        description: "Read Liquid Glass Taskbar configuration and running/pinned window items.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "taskbar.set_mode",
        category: "taskbar",
        description: "Update Liquid Glass Taskbar mode or visibility policy.",
        perm: BridgePermission::CustomizeAppearance,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "properties": {
                "mode": {"type": "string", "enum": ["disabled", "companion", "replacement"]},
                "visibility": {"type": "string", "enum": ["always_visible", "auto_hide", "intelligent_hide", "fullscreen_hide"]}
            }
        }),
    },
    ToolSpec {
        name: "taskbar.activate_window",
        category: "taskbar",
        description: "Activate or toggle a running window shown on the Liquid Glass Taskbar by hwnd.",
        perm: BridgePermission::LaunchApps,
        sensitive: true,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["hwnd"],
            "properties": { "hwnd": {"type": "integer"} }
        }),
    },
    ToolSpec {
        name: "hub.get_state",
        category: "hub",
        description: "Read Productivity Hub state, enabled tools, pinned tools, active tool, and counters.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "hub.open_tool",
        category: "hub",
        description: "Open a Productivity Hub tool or top-level island tab.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["tool"],
            "properties": {
                "tool": {"type": "string", "enum": ["clipboard", "notes", "launcher", "search", "tasks", "calendar", "screenshot", "calculator", "world_clock", "translator", "color_picker", "notif_center"]},
                "expand_island": {"type": "boolean"}
            }
        }),
    },
    ToolSpec {
        name: "hub.close_tool",
        category: "hub",
        description: "Return Productivity Hub to its Bento grid.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: empty_obj_schema,
    },
    ToolSpec {
        name: "hub.search",
        category: "hub",
        description: "Run xflot's Universal Search across tools, apps, notes, tasks, and clipboard.",
        perm: BridgePermission::ReadState,
        sensitive: false,
        destructive: false,
        schema: || json!({
            "type": "object",
            "required": ["query"],
            "properties": { "query": {"type": "string", "maxLength": 64} }
        }),
    },
];

pub fn all_tool_descriptors() -> Vec<ToolDescriptor> {
    TOOL_SPECS
        .iter()
        .map(|s| ToolDescriptor {
            name: s.name.to_string(),
            category: s.category.to_string(),
            description: s.description.to_string(),
            required_permission: s.perm.as_str().to_string(),
            sensitive: s.sensitive,
            destructive: s.destructive,
            input_schema: (s.schema)(),
        })
        .collect()
}

pub fn dispatch_request(host: &mut dyn BridgeHostContext, req: &BridgeRequest) -> BridgeResponse {
    let t0 = Instant::now();
    let cid = crate::bridge::permissions::sanitize_client_id(&req.client.client_id);

    if req.method == "tools.list" {
        return BridgeResponse::ok(req.id.clone(), json!({ "tools": all_tool_descriptors() }));
    }

    if req.method == "system.shutdown" {
        let local_mgmt = cid == "xflot-cli" || cid == "xflot-installer";
        let allowed = local_mgmt
            || host
                .bridge_mut()
                .permissions
                .authorize(
                    &cid,
                    req.client.client_name.as_deref(),
                    BridgePermission::ModifySystemSettings,
                    false,
                )
                .is_ok();
        if !allowed {
            return BridgeResponse::err(
                req.id.clone(),
                BridgeError::permission_denied("ModifySystemSettings permission required for shutdown"),
            );
        }
        let _ = host.cfg().save();
        host.bridge().permissions.save();
        host.bridge().widgets.save();
        host.bridge().save_custom_presets();
        host.request_graceful_shutdown();
        return BridgeResponse::ok(req.id.clone(), json!({ "shutting_down": true }));
    }

    if !host.cfg().ai_bridge.enabled && req.method != "bridge.status" {
        return BridgeResponse::err(
            req.id.clone(),
            BridgeError::disabled("xflot AI Bridge is currently disabled in Settings -> AI Bridge"),
        );
    }

    let Some(spec) = TOOL_SPECS.iter().find(|s| s.name == req.method) else {
        let dur = t0.elapsed().as_micros() as u64;
        host.bridge_mut().audit.record(
            &cid,
            &req.method,
            AuditOutcome::InvalidInput,
            dur,
            "Unknown tool method",
        );
        return BridgeResponse::err(
            req.id.clone(),
            BridgeError::not_found(format!("Unknown tool '{}'", req.method)),
        );
    };

    let params = if req.params.is_null() {
        json!({})
    } else {
        req.params.clone()
    };
    let schema = (spec.schema)();
    if let Err(msg) = validate_json_schema(&schema, &params) {
        let dur = t0.elapsed().as_micros() as u64;
        host.bridge_mut()
            .audit
            .record(&cid, spec.name, AuditOutcome::InvalidInput, dur, &msg);
        return BridgeResponse::err(req.id.clone(), BridgeError::invalid_input(msg));
    }

    if let Err(reason) = host.bridge_mut().permissions.authorize(
        &cid,
        req.client.client_name.as_deref(),
        spec.perm,
        spec.destructive,
    ) {
        let dur = t0.elapsed().as_micros() as u64;
        host.bridge_mut()
            .audit
            .record(&cid, spec.name, AuditOutcome::Denied, dur, &reason);
        return BridgeResponse::err(req.id.clone(), BridgeError::permission_denied(reason));
    }

    let res = execute_tool(host, &cid, spec.name, &params);
    let dur = t0.elapsed().as_micros() as u64;
    match res {
        Ok(val) => {
            host.bridge_mut()
                .audit
                .record(&cid, spec.name, AuditOutcome::Allowed, dur, "OK");
            BridgeResponse::ok(req.id.clone(), val)
        }
        Err(err) => {
            host.bridge_mut().audit.record(
                &cid,
                spec.name,
                AuditOutcome::Error,
                dur,
                &err.message,
            );
            BridgeResponse::err(req.id.clone(), err)
        }
    }
}

pub fn list_resources() -> Value {
    json!([
        {"uri": "xflot://state", "name": "xflot Application State", "mimeType": "application/json"},
        {"uri": "xflot://notes", "name": "Notes", "mimeType": "application/json"},
        {"uri": "xflot://tasks", "name": "Tasks & Projects", "mimeType": "application/json"},
        {"uri": "xflot://focus", "name": "Focus Timer & Routines", "mimeType": "application/json"},
        {"uri": "xflot://media", "name": "Media Sessions", "mimeType": "application/json"},
        {"uri": "xflot://system", "name": "System Hardware Metrics", "mimeType": "application/json"},
        {"uri": "xflot://appearance", "name": "Liquid Glass Appearance", "mimeType": "application/json"},
        {"uri": "xflot://widgets", "name": "Custom Widgets", "mimeType": "application/json"},
        {"uri": "xflot://agents", "name": "AI Agent Live Activities", "mimeType": "application/json"},
        {"uri": "xflot://events", "name": "Recent Synchronization Events", "mimeType": "application/json"}
    ])
}

pub fn read_resource(
    host: &mut dyn BridgeHostContext,
    client: &ClientIdentity,
    uri: &str,
) -> Result<Value, BridgeError> {
    let method = match uri {
        "xflot://state" => "state.get",
        "xflot://notes" => "notes.list",
        "xflot://tasks" => "tasks.list",
        "xflot://focus" => "focus.get_state",
        "xflot://media" => "media.get_sessions",
        "xflot://system" => "system.get_overview",
        "xflot://appearance" => "appearance.get",
        "xflot://widgets" => "widgets.list",
        "xflot://agents" => "agents.list",
        "xflot://events" => "events.poll",
        _ => return Err(BridgeError::not_found(format!("Unknown resource '{}'", uri))),
    };
    let resp = dispatch_request(
        host,
        &BridgeRequest {
            id: "res".into(),
            client: client.clone(),
            method: method.into(),
            params: json!({}),
        },
    );
    if resp.ok {
        Ok(resp.result.unwrap_or_else(|| json!({})))
    } else {
        Err(resp.error.unwrap_or_else(|| BridgeError::internal("Resource read failed")))
    }
}

fn execute_tool(
    host: &mut dyn BridgeHostContext,
    cid: &str,
    method: &str,
    p: &Value,
) -> Result<Value, BridgeError> {
    match method {
        "state.get" => Ok(build_state_summary(host)),
        "bridge.status" => {
            let snap = host.bridge().ui_snapshot(&host.cfg().ai_bridge);
            Ok(json!({
                "enabled": snap.enabled,
                "pipe_name": snap.pipe_name,
                "pipe_listening": snap.pipe_listening,
                "http_enabled": snap.http_enabled,
                "http_port": snap.http_port,
                "cli_path": snap.cli_path,
                "tool_count": snap.tool_count,
                "active_sessions": snap.sessions.len(),
                "custom_widgets": snap.widgets.len(),
                "clients": snap.clients.len(),
                "events_seq": snap.total_events
            }))
        }
        "bridge.audit" => {
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(40) as usize;
            Ok(json!({ "entries": host.bridge().audit.recent(limit) }))
        }
        "bridge.disconnect" => {
            let n = host.bridge_mut().sessions.disconnect_client(cid);
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "disconnected",
                json!({ "client_id": cid, "sessions_disconnected": n }),
            );
            host.notify_ui_dirty();
            Ok(json!({ "disconnected_sessions": n, "client_id": cid }))
        }
        "events.poll" => {
            let since = p.get("since_seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            let events = host.bridge().events.poll_since(since, limit);
            Ok(json!({
                "latest_seq": host.bridge().events.latest_seq(),
                "events": events
            }))
        }

        // --- Notes ---
        "notes.list" => {
            let folder = p.get("folder").and_then(|v| v.as_str());
            let tag = p.get("tag").and_then(|v| v.as_str());
            let list = host.activity_mut().hub.notes_mut().search_notes("", tag, folder);
            Ok(json!({ "count": list.len(), "notes": list }))
        }
        "notes.get" => {
            let id = req_u64(p, "id")?;
            let note = host
                .activity_mut()
                .hub
                .notes_mut()
                .get_note(id)
                .cloned()
                .ok_or_else(|| BridgeError::not_found(format!("Note {} not found", id)))?;
            Ok(json!({ "note": note }))
        }
        "notes.create" => {
            let title = p.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let content = p.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let tags = str_array(p.get("tags"));
            let folder = p.get("folder").and_then(|v| v.as_str()).map(|s| s.to_string());
            let pinned = p.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            let select = p.get("select").and_then(|v| v.as_bool()).unwrap_or(false);
            let note = host
                .activity_mut()
                .hub
                .notes_mut()
                .create_note_with(title, content, tags, folder, pinned, select);
            host.activity_mut().hub.sync_editor_from_model();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::NoteChanged,
                "created",
                json!({ "id": note.id, "title": note.title }),
            );
            Ok(json!({ "note": note }))
        }
        "notes.update" => {
            let id = req_u64(p, "id")?;
            let force = p.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            if !force && host.activity().hub.has_active_user_note_edit(id) {
                return Err(BridgeError::conflict(
                    "Note is currently being edited by the user in the UI; retry after user finishes or pass expected_revision/force",
                ));
            }
            let title = p.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let content = p.get("content").and_then(|v| v.as_str()).map(|s| s.to_string());
            let tags = p.get("tags").map(|v| str_array(Some(v)));
            let folder = p.get("folder").and_then(|v| v.as_str()).map(|s| s.to_string());
            let pinned = p.get("pinned").and_then(|v| v.as_bool());
            let expected_rev = p.get("expected_revision").and_then(|v| v.as_u64());
            let note = host
                .activity_mut()
                .hub
                .notes_mut()
                .update_note_with(id, title, content, tags, folder, pinned, expected_rev)
                .map_err(|e| match e {
                    "revision_conflict" => BridgeError::conflict("Note revision conflict"),
                    _ => BridgeError::not_found(format!("Note {} not found", id)),
                })?;
            host.activity_mut().hub.sync_editor_from_model();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::NoteChanged,
                "updated",
                json!({ "id": note.id, "revision": note.revision }),
            );
            Ok(json!({ "note": note }))
        }
        "notes.delete" => {
            let id = req_u64(p, "id")?;
            if host.activity().hub.has_active_user_note_edit(id) {
                return Err(BridgeError::conflict(
                    "Cannot delete note while user is actively editing it",
                ));
            }
            if !host.activity_mut().hub.notes_mut().delete_note_by_id(id) {
                return Err(BridgeError::not_found(format!("Note {} not found", id)));
            }
            host.activity_mut().hub.sync_editor_from_model();
            host.notify_ui_dirty();
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::NoteChanged, "deleted", json!({ "id": id }));
            Ok(json!({ "deleted": id }))
        }
        "notes.search" => {
            let q = p.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let tag = p.get("tag").and_then(|v| v.as_str());
            let folder = p.get("folder").and_then(|v| v.as_str());
            let list = host.activity_mut().hub.notes_mut().search_notes(q, tag, folder);
            Ok(json!({ "count": list.len(), "notes": list }))
        }
        "notes.append" => {
            let id = req_u64(p, "id")?;
            let force = p.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            if !force && host.activity().hub.has_active_user_note_edit(id) {
                return Err(BridgeError::conflict(
                    "Note is currently being edited by the user in the UI",
                ));
            }
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let newline = p.get("newline").and_then(|v| v.as_bool()).unwrap_or(true);
            let expected_rev = p.get("expected_revision").and_then(|v| v.as_u64());
            let note = host
                .activity_mut()
                .hub
                .notes_mut()
                .append_to_note(id, text, newline, expected_rev)
                .map_err(|e| match e {
                    "revision_conflict" => BridgeError::conflict("Note revision conflict"),
                    _ => BridgeError::not_found(format!("Note {} not found", id)),
                })?;
            host.activity_mut().hub.sync_editor_from_model();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::NoteChanged,
                "appended",
                json!({ "id": note.id, "revision": note.revision }),
            );
            Ok(json!({ "note": note }))
        }
        "notes.organize" => {
            let id = req_u64(p, "id")?;
            let folder = p.get("folder").and_then(|v| v.as_str()).map(|s| s.to_string());
            let add_tags = str_array(p.get("add_tags"));
            let remove_tags = str_array(p.get("remove_tags"));
            let pinned = p.get("pinned").and_then(|v| v.as_bool());
            let note = host
                .activity_mut()
                .hub
                .notes_mut()
                .organize_note(id, folder, add_tags, remove_tags, pinned)
                .map_err(|_| BridgeError::not_found(format!("Note {} not found", id)))?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::NoteChanged,
                "organized",
                json!({ "id": note.id }),
            );
            Ok(json!({ "note": note }))
        }
        "notes.export" => {
            let id = req_u64(p, "id")?;
            let fmt = p.get("format").and_then(|v| v.as_str()).unwrap_or("markdown");
            let (path, content) = host
                .activity_mut()
                .hub
                .notes_mut()
                .export_note_data(id, fmt)
                .map_err(|_| BridgeError::not_found(format!("Note {} not found", id)))?;
            Ok(json!({ "id": id, "path": path, "format": fmt, "content": content }))
        }

        // --- Tasks ---
        "tasks.list" => {
            let project = p.get("project").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let completed = p.get("completed").and_then(|v| v.as_bool());
            let tm = host.activity_mut().hub.tasks_mut();
            tm.ensure_loaded();
            let items: Vec<_> = tm
                .items
                .iter()
                .filter(|it| {
                    project
                        .as_ref()
                        .map(|pr| {
                            it.project
                                .as_ref()
                                .map(|p| p.to_ascii_lowercase() == *pr)
                                .unwrap_or(false)
                        })
                        .unwrap_or(true)
                        && completed.map(|c| it.completed == c).unwrap_or(true)
                })
                .cloned()
                .collect();
            let (done, total) = tm.stats();
            Ok(json!({
                "stats": { "completed": done, "total": total, "pending": total.saturating_sub(done) },
                "projects": tm.projects,
                "tasks": items
            }))
        }
        "tasks.create" => {
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let pri = p
                .get("priority")
                .and_then(|v| v.as_str())
                .and_then(TaskPriority::from_str_opt)
                .unwrap_or(TaskPriority::Medium);
            let project = p.get("project").and_then(|v| v.as_str()).map(|s| s.to_string());
            let due_date = p.get("due_date").and_then(|v| v.as_str()).map(|s| s.to_string());
            let due_hhmm = p.get("due_hhmm").and_then(|v| v.as_str()).map(|s| s.to_string());
            let subtasks = str_array(p.get("subtasks"));
            let item = host
                .activity_mut()
                .hub
                .tasks_mut()
                .create_task_full(title, pri, due_hhmm, due_date, project, subtasks)
                .ok_or_else(|| BridgeError::invalid_input("Task title cannot be empty"))?;
            let (done, total) = host.activity_mut().hub.tasks_mut().stats();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::TaskChanged,
                "created",
                json!({ "id": item.id, "completed": done, "total": total }),
            );
            Ok(json!({ "task": item, "stats": { "completed": done, "total": total } }))
        }
        "tasks.update" => {
            let id = req_u64(p, "id")?;
            let title = p.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let pri = p
                .get("priority")
                .and_then(|v| v.as_str())
                .and_then(TaskPriority::from_str_opt);
            let project = p.get("project").map(|v| v.as_str().map(|s| s.to_string()));
            let due_date = p.get("due_date").map(|v| v.as_str().map(|s| s.to_string()));
            let due_hhmm = p.get("due_hhmm").map(|v| v.as_str().map(|s| s.to_string()));
            let completed = p.get("completed").and_then(|v| v.as_bool());
            let add_sub = p.get("add_subtask").and_then(|v| v.as_str()).map(|s| s.to_string());

            let tm = host.activity_mut().hub.tasks_mut();
            let mut item = tm
                .update_task_full(id, title, pri, due_hhmm, due_date, project, completed, None)
                .map_err(|e| match e {
                    "task_being_edited_by_user" => BridgeError::conflict("Task is being edited by user"),
                    _ => BridgeError::not_found(format!("Task {} not found", id)),
                })?;
            if let Some(st) = add_sub {
                item = tm
                    .add_subtask(id, &st)
                    .map_err(|e| BridgeError::invalid_input(e))?;
            }
            let (done, total) = tm.stats();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::TaskChanged,
                "updated",
                json!({ "id": item.id, "completed": done, "total": total }),
            );
            Ok(json!({ "task": item, "stats": { "completed": done, "total": total } }))
        }
        "tasks.complete" => {
            let id = req_u64(p, "id")?;
            let completed = p.get("completed").and_then(|v| v.as_bool()).unwrap_or(true);
            let item = host
                .activity_mut()
                .hub
                .tasks_mut()
                .set_completed(id, completed)
                .map_err(|_| BridgeError::not_found(format!("Task {} not found", id)))?;
            let (done, total) = host.activity_mut().hub.tasks_mut().stats();
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::TaskChanged,
                "completed",
                json!({ "id": item.id, "completed": item.completed }),
            );
            Ok(json!({ "task": item, "stats": { "completed": done, "total": total } }))
        }
        "tasks.delete" => {
            let id = req_u64(p, "id")?;
            if host.activity().hub.tasks.as_ref().and_then(|t| t.editing_task_id) == Some(id) {
                return Err(BridgeError::conflict("Cannot delete task currently being edited by user"));
            }
            if !host.activity_mut().hub.tasks_mut().delete_task_checked(id) {
                return Err(BridgeError::not_found(format!("Task {} not found", id)));
            }
            host.notify_ui_dirty();
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::TaskChanged, "deleted", json!({ "id": id }));
            Ok(json!({ "deleted": id }))
        }
        "tasks.reorder" => {
            let ids: Vec<u64> = p
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_u64()).collect())
                .unwrap_or_default();
            let reordered = host
                .activity_mut()
                .hub
                .tasks_mut()
                .reorder_tasks(&ids)
                .map_err(BridgeError::invalid_input)?;
            host.notify_ui_dirty();
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::TaskChanged, "reordered", json!({ "ids": ids }));
            Ok(json!({ "tasks": reordered }))
        }
        "tasks.create_project" => {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let proj = host
                .activity_mut()
                .hub
                .tasks_mut()
                .create_project(name)
                .map_err(BridgeError::invalid_input)?;
            host.notify_ui_dirty();
            Ok(json!({ "project": proj }))
        }
        "tasks.set_priority" => {
            let id = req_u64(p, "id")?;
            let pri_str = p.get("priority").and_then(|v| v.as_str()).unwrap_or("medium");
            let pri = TaskPriority::from_str_opt(pri_str)
                .ok_or_else(|| BridgeError::invalid_input("Invalid priority"))?;
            let item = host
                .activity_mut()
                .hub
                .tasks_mut()
                .set_priority(id, pri)
                .map_err(|_| BridgeError::not_found(format!("Task {} not found", id)))?;
            host.notify_ui_dirty();
            Ok(json!({ "task": item }))
        }
        "tasks.set_due_date" => {
            let id = req_u64(p, "id")?;
            let due_date = p.get("due_date").and_then(|v| v.as_str()).map(|s| s.to_string());
            let due_hhmm = p.get("due_hhmm").and_then(|v| v.as_str()).map(|s| s.to_string());
            let item = host
                .activity_mut()
                .hub
                .tasks_mut()
                .set_due_date(id, due_date, due_hhmm)
                .map_err(|_| BridgeError::not_found(format!("Task {} not found", id)))?;
            host.notify_ui_dirty();
            Ok(json!({ "task": item }))
        }

        // --- Focus ---
        "focus.get_state" => Ok(focus_state_json(host)),
        "focus.start" => {
            let cfg = host.cfg().clone();
            let task_id = p.get("task_id").and_then(|v| v.as_u64());
            let note_id = p.get("note_id").and_then(|v| v.as_u64());
            if let Some(rid) = p.get("routine_id").and_then(|v| v.as_str()) {
                let mut view = host.activity().timer.clone();
                let res = host.focus_mut().start_routine(rid, &cfg, &mut view);
                match res {
                    Ok(_) => {
                        host.activity_mut().timer = view;
                    }
                    Err(e) => return Err(BridgeError::not_found(e)),
                }
            } else {
                let mut mins = p.get("minutes").and_then(|v| v.as_u64()).map(|m| m as u32);
                if let Some(pid) = p.get("preset_id").and_then(|v| v.as_str()) {
                    let preset = host
                        .focus()
                        .find_preset(pid)
                        .ok_or_else(|| BridgeError::not_found(format!("Preset '{}' not found", pid)))?;
                    let c = host.cfg_mut();
                    c.focus.focus_minutes = preset.focus_minutes;
                    c.focus.short_break_minutes = preset.short_break_minutes;
                    c.focus.long_break_minutes = preset.long_break_minutes;
                    c.focus.sessions_per_cycle = preset.sessions_per_cycle;
                    c.focus.daily_goal_minutes = preset.daily_goal_minutes;
                    c.focus.auto_start_breaks = preset.auto_start_breaks;
                    c.focus.enable_dnd_during_focus = preset.enable_dnd;
                    if mins.is_none() {
                        mins = Some(preset.focus_minutes);
                    }
                }
                let mode = parse_timer_mode(p.get("mode").and_then(|v| v.as_str()));
                let cfg_now = host.cfg().clone();
                let mut view = host.activity().timer.clone();
                host.focus_mut()
                    .start_custom(mode, mins, task_id, note_id, &cfg_now, &mut view);
                host.activity_mut().timer = view;
            }
            host.notify_focus_changed();
            let ev_payload = focus_state_json(host);
            host.bridge_mut().events.emit(
                BridgeEventKind::FocusChanged,
                "started",
                ev_payload,
            );
            Ok(focus_state_json(host))
        }
        "focus.pause" => {
            let cfg = host.cfg().clone();
            let mut view = host.activity().timer.clone();
            let changed = host.focus_mut().pause(&cfg, &mut view);
            host.activity_mut().timer = view;
            if changed {
                host.notify_focus_changed();
                let ev_payload = focus_state_json(host);
                host.bridge_mut()
                    .events
                    .emit(BridgeEventKind::FocusChanged, "paused", ev_payload);
            }
            Ok(focus_state_json(host))
        }
        "focus.resume" => {
            let cfg = host.cfg().clone();
            let mut view = host.activity().timer.clone();
            let changed = host.focus_mut().resume(&cfg, &mut view);
            host.activity_mut().timer = view;
            if changed {
                host.notify_focus_changed();
                let ev_payload = focus_state_json(host);
                host.bridge_mut()
                    .events
                    .emit(BridgeEventKind::FocusChanged, "resumed", ev_payload);
            }
            Ok(focus_state_json(host))
        }
        "focus.reset" => {
            let cfg = host.cfg().clone();
            let mut view = host.activity().timer.clone();
            host.focus_mut().reset(&cfg, &mut view);
            host.activity_mut().timer = view;
            host.notify_focus_changed();
            let ev_payload = focus_state_json(host);
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::FocusChanged, "reset", ev_payload);
            Ok(focus_state_json(host))
        }
        "focus.stop" => {
            let cfg = host.cfg().clone();
            let mut view = host.activity().timer.clone();
            host.focus_mut().stop(&cfg, &mut view);
            host.activity_mut().timer = view;
            host.notify_focus_changed();
            let ev_payload = focus_state_json(host);
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::FocusChanged, "stopped", ev_payload);
            Ok(focus_state_json(host))
        }
        "focus.create_preset" => {
            let preset = FocusPreset {
                id: p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                name: p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                focus_minutes: p.get("focus_minutes").and_then(|v| v.as_u64()).unwrap_or(25) as u32,
                short_break_minutes: p.get("short_break_minutes").and_then(|v| v.as_u64()).unwrap_or(5) as u32,
                long_break_minutes: p.get("long_break_minutes").and_then(|v| v.as_u64()).unwrap_or(15) as u32,
                sessions_per_cycle: p.get("sessions_per_cycle").and_then(|v| v.as_u64()).unwrap_or(4) as u32,
                daily_goal_minutes: p.get("daily_goal_minutes").and_then(|v| v.as_u64()).unwrap_or(100) as u32,
                auto_start_breaks: p.get("auto_start_breaks").and_then(|v| v.as_bool()).unwrap_or(true),
                enable_dnd: p.get("enable_dnd").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let created = host
                .focus_mut()
                .create_preset(preset)
                .map_err(BridgeError::invalid_input)?;
            Ok(json!({ "preset": created }))
        }
        "focus.update_preset" => {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let updated = host
                .focus_mut()
                .update_preset(
                    id,
                    p.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    p.get("focus_minutes").and_then(|v| v.as_u64()).map(|v| v as u32),
                    p.get("short_break_minutes").and_then(|v| v.as_u64()).map(|v| v as u32),
                    p.get("long_break_minutes").and_then(|v| v.as_u64()).map(|v| v as u32),
                    p.get("sessions_per_cycle").and_then(|v| v.as_u64()).map(|v| v as u32),
                    p.get("daily_goal_minutes").and_then(|v| v.as_u64()).map(|v| v as u32),
                    p.get("auto_start_breaks").and_then(|v| v.as_bool()),
                    p.get("enable_dnd").and_then(|v| v.as_bool()),
                )
                .map_err(|_| BridgeError::not_found(format!("Preset '{}' not found", id)))?;
            Ok(json!({ "preset": updated }))
        }
        "focus.create_routine" => {
            let stages_arr = p
                .get("stages")
                .and_then(|v| v.as_array())
                .ok_or_else(|| BridgeError::invalid_input("stages array required"))?;
            let mut stages = Vec::with_capacity(stages_arr.len());
            for s in stages_arr {
                let mins = s.get("minutes").and_then(|v| v.as_u64()).unwrap_or(25) as u32;
                let mode = parse_timer_mode(s.get("mode").and_then(|v| v.as_str()));
                let label = s
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or(mode.label())
                    .to_string();
                stages.push(RoutineStage {
                    label,
                    mode,
                    duration_minutes: mins,
                });
            }
            let routine = FocusRoutine {
                id: p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                name: p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                stages,
                task_id: p.get("task_id").and_then(|v| v.as_u64()),
                note_id: p.get("note_id").and_then(|v| v.as_u64()),
                auto_advance: p.get("auto_advance").and_then(|v| v.as_bool()).unwrap_or(true),
                enable_dnd: p.get("enable_dnd").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let created = host
                .focus_mut()
                .create_routine(routine)
                .map_err(BridgeError::invalid_input)?;
            if p.get("start_now").and_then(|v| v.as_bool()).unwrap_or(false) {
                let cfg = host.cfg().clone();
                let mut view = host.activity().timer.clone();
                let _ = host.focus_mut().start_routine(&created.id, &cfg, &mut view);
                host.activity_mut().timer = view;
                host.notify_focus_changed();
            }
            host.bridge_mut().events.emit(
                BridgeEventKind::FocusChanged,
                "routine_created",
                json!({ "routine": created }),
            );
            Ok(json!({ "routine": created, "state": focus_state_json(host) }))
        }
        "focus.get_statistics" => {
            let cfg = host.cfg().clone();
            let stats = host.focus_mut().statistics(&cfg);
            Ok(json!({ "statistics": stats }))
        }

        // --- Media ---
        "media.get_sessions" => {
            let sessions = host.media_get_sessions();
            Ok(json!({ "count": sessions.len(), "sessions": sessions }))
        }
        "media.get_state" => {
            let m = &host.activity().media;
            let (vol, muted) = get_volume_state();
            Ok(json!({
                "active": m.active,
                "session_key": m.session_key,
                "title": m.title,
                "artist": m.artist,
                "is_playing": m.clock.is_playing(),
                "is_live": m.is_live,
                "has_duration": m.clock.duration_ms() > 0,
                "position_ms": m.clock.position_ms(Instant::now()),
                "duration_ms": m.clock.duration_ms(),
                "source_app": m.source_app,
                "source_label": m.source_label,
                "capabilities": {
                    "can_seek": m.can_seek,
                    "can_prev": m.can_prev,
                    "can_next": m.can_next
                },
                "volume_pct": (vol * 100.0).round(),
                "muted": muted
            }))
        }
        "media.select_session" => {
            let key = p.get("session_key").and_then(|v| v.as_str()).unwrap_or("");
            let info = host
                .media_select_session(key)
                .map_err(BridgeError::not_found)?;
            Ok(json!({ "selected": info }))
        }
        "media.play" => {
            let key = p.get("session_key").and_then(|v| v.as_str());
            let out = host.media_play(key);
            Ok(serde_json::to_value(out).unwrap_or_else(|_| json!({})))
        }
        "media.pause" => {
            let key = p.get("session_key").and_then(|v| v.as_str());
            let out = host.media_pause(key);
            Ok(serde_json::to_value(out).unwrap_or_else(|_| json!({})))
        }
        "media.next" => {
            let key = p.get("session_key").and_then(|v| v.as_str());
            let out = host.media_next(key);
            Ok(serde_json::to_value(out).unwrap_or_else(|_| json!({})))
        }
        "media.previous" => {
            let key = p.get("session_key").and_then(|v| v.as_str());
            let out = host.media_previous(key);
            Ok(serde_json::to_value(out).unwrap_or_else(|_| json!({})))
        }
        "media.seek" => {
            let key = p.get("session_key").and_then(|v| v.as_str());
            let pos_ms = req_u64(p, "position_ms")?;
            let out = host.media_seek(key, pos_ms);
            Ok(serde_json::to_value(out).unwrap_or_else(|_| json!({})))
        }
        "media.set_volume" => {
            let pct = p.get("percent").and_then(|v| v.as_f64()).unwrap_or(50.0) as f32;
            set_volume((pct / 100.0).clamp(0.0, 1.0));
            let (lvl, muted) = get_volume_state();
            host.activity_mut().volume_level = lvl;
            host.activity_mut().volume_muted = muted;
            host.notify_ui_dirty();
            Ok(json!({ "volume_pct": (lvl * 100.0).round(), "muted": muted }))
        }
        "media.mute" => {
            let target = p.get("muted").and_then(|v| v.as_bool());
            let (_, cur_muted) = get_volume_state();
            let next_m = target.unwrap_or(!cur_muted);
            let _ = set_mute(next_m);
            let (lvl, muted) = get_volume_state();
            host.activity_mut().volume_level = lvl;
            host.activity_mut().volume_muted = muted;
            host.notify_ui_dirty();
            Ok(json!({ "volume_pct": (lvl * 100.0).round(), "muted": muted }))
        }

        // --- System ---
        "system.get_overview" => {
            let s = host.sample_system(false);
            Ok(sysmon_overview_json(&s))
        }
        "system.get_cpu" => {
            let s = host.sample_system(false);
            Ok(json!({
                "name": s.cpu_name,
                "cores": s.cpu_cores,
                "usage_pct": s.cpu_pct,
                "freq_ghz": s.cpu_freq_ghz,
                "temp_c": s.cpu_temp_c
            }))
        }
        "system.get_gpu" => {
            let s = host.sample_system(false);
            let adapters: Vec<Value> = s
                .gpu_adapters
                .iter()
                .map(|g| {
                    json!({
                        "name": g.name,
                        "util_pct": g.util_pct,
                        "vram_used_gb": g.vram_used_gb,
                        "vram_total_gb": g.vram_total_gb,
                        "temp_c": g.temp_c,
                        "sleeping": g.sleeping
                    })
                })
                .collect();
            Ok(json!({
                "present": s.gpu_present,
                "active_name": s.gpu_name,
                "sleeping": s.gpu_sleeping,
                "usage_pct": s.gpu_pct,
                "temp_c": s.gpu_temp_c,
                "vram_used_gb": s.gpu_vram_used_gb,
                "vram_total_gb": s.gpu_vram_total_gb,
                "adapters": adapters
            }))
        }
        "system.get_ram" => {
            let s = host.sample_system(false);
            Ok(json!({
                "used_gb": s.ram_used_gb,
                "available_gb": s.ram_avail_gb,
                "total_gb": s.ram_total_gb,
                "usage_pct": s.ram_pct
            }))
        }
        "system.get_disk" => {
            let s = host.sample_system(false);
            let drives: Vec<Value> = s
                .drives
                .iter()
                .map(|d| {
                    json!({
                        "letter": d.letter,
                        "used_gb": d.used_gb,
                        "free_gb": d.free_gb,
                        "total_gb": d.total_gb,
                        "usage_pct": d.pct
                    })
                })
                .collect();
            Ok(json!({
                "used_gb": s.disk_used_gb,
                "free_gb": s.disk_free_gb,
                "total_gb": s.disk_total_gb,
                "usage_pct": s.disk_pct,
                "active_pct": s.disk_active_pct,
                "throughput_kbps": s.disk_throughput_kbps,
                "drives": drives
            }))
        }
        "system.get_network" => {
            let s = host.sample_system(false);
            Ok(json!({
                "adapter": s.net_label,
                "download_kbps": s.net_down_kbps,
                "upload_kbps": s.net_up_kbps
            }))
        }
        "system.get_battery" => {
            let s = host.sample_system(false);
            Ok(json!({
                "percentage": s.battery_pct,
                "charging": s.charging,
                "ac_online": s.ac_online,
                "battery_saver": s.battery_saver,
                "power_mode": s.power_mode,
                "remaining_secs": s.battery_life_secs
            }))
        }
        "system.get_processes" => {
            let s = host.sample_system(true);
            let procs: Vec<Value> = s
                .top_processes
                .unwrap_or_default()
                .into_iter()
                .map(|pr| json!({"pid": pr.pid, "name": pr.name, "cpu_pct": pr.cpu_pct, "mem_mb": pr.mem_mb}))
                .collect();
            Ok(json!({ "processes": procs }))
        }
        "system.get_uptime" => {
            let s = host.sample_system(false);
            Ok(json!({ "uptime_secs": s.uptime_secs }))
        }
        "system.get_hardware" => {
            let s = host.sample_system(false);
            Ok(json!({
                "cpu_name": s.cpu_name,
                "cpu_cores": s.cpu_cores,
                "ram_total_gb": s.ram_total_gb,
                "gpu_name": s.gpu_name,
                "drive_count": s.drives.len()
            }))
        }
        "system.set_volume" => {
            if let Some(pct) = p.get("percent").and_then(|v| v.as_f64()) {
                set_volume((pct as f32 / 100.0).clamp(0.0, 1.0));
            }
            if let Some(muted) = p.get("muted").and_then(|v| v.as_bool()) {
                let _ = set_mute(muted);
            }
            let (lvl, muted) = get_volume_state();
            host.activity_mut().volume_level = lvl;
            host.activity_mut().volume_muted = muted;
            host.notify_ui_dirty();
            Ok(json!({ "volume_pct": (lvl * 100.0).round(), "muted": muted }))
        }
        "system.set_brightness" => {
            let pct = req_u64(p, "percent")?.min(100) as u8;
            match set_brightness_pct(pct) {
                Ok(confirmed) => {
                    host.set_current_brightness_pct(confirmed);
                    Ok(json!({ "supported": true, "brightness_pct": confirmed }))
                }
                Err(msg) => Err(BridgeError {
                    code: "UNSUPPORTED_HARDWARE".to_string(),
                    message: msg.to_string(),
                    exit_code: 1,
                    details: Some(json!({ "cached_pct": host.current_brightness_pct(), "live_pct": get_brightness_pct() })),
                }),
            }
        }

        // --- Appearance ---
        "appearance.get" => Ok(appearance_json(host)),
        "appearance.update" | "appearance.preview" => {
            let is_preview = method == "appearance.preview"
                || p.get("preview").and_then(|v| v.as_bool()).unwrap_or(false);
            if is_preview {
                if host.bridge().appearance_preview_baseline.is_none() {
                    let cur = host.cfg().clone();
                    host.bridge_mut().appearance_preview_baseline = Some(cur);
                }
            } else {
                let cur = host.cfg().clone();
                host.bridge_mut().push_appearance_undo(&cur);
                host.bridge_mut().appearance_preview_baseline = None;
            }
            apply_appearance_patch(host.cfg_mut(), p)?;
            host.notify_appearance_changed(!is_preview);
            let ev_payload = appearance_json(host);
            host.bridge_mut().events.emit(
                BridgeEventKind::AppearanceChanged,
                if is_preview { "preview" } else { "updated" },
                ev_payload,
            );
            Ok(appearance_json(host))
        }
        "appearance.create_preset" => {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if name.is_empty() {
                return Err(BridgeError::invalid_input("Preset name cannot be empty"));
            }
            let patch = p.get("patch").cloned().unwrap_or_else(|| appearance_json(host));
            host.bridge_mut()
                .appearance_presets
                .retain(|pr| !pr.name.eq_ignore_ascii_case(&name));
            host.bridge_mut().appearance_presets.push(CustomAppearancePreset {
                name: name.clone(),
                patch,
            });
            host.bridge().save_custom_presets();
            Ok(json!({ "created": name }))
        }
        "appearance.apply_preset" => {
            let name = p.get("preset").and_then(|v| v.as_str()).unwrap_or("");
            let target = p.get("target").and_then(|v| v.as_str()).unwrap_or("both");
            let cur = host.cfg().clone();
            host.bridge_mut().push_appearance_undo(&cur);
            apply_named_preset(host, name, target)?;
            host.notify_appearance_changed(true);
            host.bridge_mut().events.emit(
                BridgeEventKind::AppearanceChanged,
                "preset_applied",
                json!({ "preset": name }),
            );
            Ok(appearance_json(host))
        }
        "appearance.restore" => {
            let mode = p.get("mode").and_then(|v| v.as_str()).unwrap_or("undo");
            match mode {
                "cancel_preview" => {
                    if let Some(base) = host.bridge_mut().appearance_preview_baseline.take() {
                        *host.cfg_mut() = base;
                    } else {
                        return Err(BridgeError::not_found("No active appearance preview to cancel"));
                    }
                }
                "defaults" => {
                    let cur = host.cfg().clone();
                    host.bridge_mut().push_appearance_undo(&cur);
                    let bridge_cfg = host.cfg().ai_bridge.clone();
                    *host.cfg_mut() = Config::default();
                    host.cfg_mut().ai_bridge = bridge_cfg;
                }
                _ => {
                    if let Some(prev) = host.bridge_mut().appearance_undo.pop() {
                        *host.cfg_mut() = prev;
                    } else if let Some(base) = host.bridge_mut().appearance_preview_baseline.take() {
                        *host.cfg_mut() = base;
                    } else {
                        return Err(BridgeError::not_found("Appearance undo history is empty"));
                    }
                }
            }
            host.notify_appearance_changed(true);
            host.bridge_mut().events.emit(
                BridgeEventKind::AppearanceChanged,
                "restored",
                json!({ "mode": mode }),
            );
            Ok(appearance_json(host))
        }

        // --- Custom Widgets ---
        "widgets.create" => {
            let w: CustomWidget = serde_json::from_value(p.clone())
                .map_err(|e| BridgeError::invalid_input(format!("Invalid widget schema: {}", e)))?;
            let created = host
                .bridge_mut()
                .widgets
                .create_widget(w, cid)
                .map_err(BridgeError::invalid_input)?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::WidgetChanged,
                "created",
                json!({ "id": created.id }),
            );
            Ok(json!({ "widget": created }))
        }
        "widgets.update" => {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let title = p.get("title").and_then(|v| v.as_str()).map(|s| s.to_string());
            let subtitle = p.get("subtitle").map(|v| v.as_str().map(|s| s.to_string()));
            let visible = p.get("visible").and_then(|v| v.as_bool());
            let priority = p.get("priority").and_then(|v| v.as_u64()).map(|n| n as u32);
            let state_patch: Option<BTreeMap<String, String>> = p
                .get("state")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let root = if let Some(rv) = p.get("root") {
                Some(
                    serde_json::from_value(rv.clone())
                        .map_err(|e| BridgeError::invalid_input(format!("Invalid widget root: {}", e)))?,
                )
            } else {
                None
            };
            let updated = host
                .bridge_mut()
                .widgets
                .update_widget(id, title, subtitle, visible, priority, state_patch, root)
                .map_err(|e| {
                    if e.contains("not found") {
                        BridgeError::not_found(e)
                    } else {
                        BridgeError::invalid_input(e)
                    }
                })?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::WidgetChanged,
                "updated",
                json!({ "id": updated.id }),
            );
            Ok(json!({ "widget": updated }))
        }
        "widgets.delete" => {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if !host.bridge_mut().widgets.delete_widget(id) {
                return Err(BridgeError::not_found(format!("Widget '{}' not found", id)));
            }
            host.notify_ui_dirty();
            host.bridge_mut()
                .events
                .emit(BridgeEventKind::WidgetChanged, "deleted", json!({ "id": id }));
            Ok(json!({ "deleted": id }))
        }
        "widgets.list" => {
            let list = &host.bridge().widgets.widgets;
            Ok(json!({ "count": list.len(), "widgets": list }))
        }
        "widgets.show" => {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let w = host
                .bridge_mut()
                .widgets
                .set_visible(id, true)
                .map_err(BridgeError::not_found)?;
            if p.get("focus_island").and_then(|v| v.as_bool()).unwrap_or(false) {
                host.activity_mut().expanded = true;
                host.activity_mut().active_tab = ActivityKind::Agents;
                host.bridge_mut().sessions.subview_widgets = true;
            }
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::WidgetChanged,
                "shown",
                json!({ "id": w.id }),
            );
            Ok(json!({ "widget": w }))
        }
        "widgets.hide" => {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let w = host
                .bridge_mut()
                .widgets
                .set_visible(id, false)
                .map_err(BridgeError::not_found)?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::WidgetChanged,
                "hidden",
                json!({ "id": w.id }),
            );
            Ok(json!({ "widget": w }))
        }

        // --- Agent Live Activities ---
        "agents.register" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).map(|s| s.to_string());
            let name = p.get("agent_name").and_then(|v| v.as_str()).unwrap_or(cid).to_string();
            let proj = p.get("project_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let task = p.get("current_task").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let stage = p.get("current_stage").and_then(|v| v.as_str()).unwrap_or("Ready").to_string();
            let acts = str_array(p.get("supported_actions"));
            let sess = host
                .bridge_mut()
                .sessions
                .register(cid, sid, name, proj, task, stage, acts);
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "registered",
                json!({ "session_id": sess.session_id }),
            );
            Ok(json!({ "session": sess }))
        }
        "agents.update_activity" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let status = match p.get("status").and_then(|v| v.as_str()) {
                Some(s) => Some(
                    AgentStatus::from_str_opt(s)
                        .ok_or_else(|| BridgeError::invalid_input("Invalid agent status"))?,
                ),
                None => None,
            };
            let task = p.get("current_task").and_then(|v| v.as_str()).map(|s| s.to_string());
            let stage = p.get("current_stage").and_then(|v| v.as_str()).map(|s| s.to_string());
            let prog = p.get("progress_pct").and_then(|v| v.as_f64()).map(|n| n as f32);
            let eta = p.get("eta_secs").and_then(|v| v.as_u64());
            let steps = p.get("completed_steps").map(|v| str_array(Some(v)));
            let add_step = p.get("add_step").and_then(|v| v.as_str()).map(|s| s.to_string());
            let approval = p.get("approval_request").map(|v| {
                if v.is_null() {
                    None
                } else {
                    Some(AgentApprovalRequest {
                        request_id: v.get("request_id").and_then(|x| x.as_str()).unwrap_or("req").to_string(),
                        title: v.get("title").and_then(|x| x.as_str()).unwrap_or("Approval Requested").to_string(),
                        detail: v.get("detail").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        decision: None,
                    })
                }
            });
            let acts = p.get("supported_actions").map(|v| str_array(Some(v)));
            let sess = host
                .bridge_mut()
                .sessions
                .update_activity(sid, status, task, stage, prog, eta, steps, add_step, approval, acts)
                .map_err(|_| BridgeError::not_found(format!("Agent session '{}' not found", sid)))?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "updated",
                json!({ "session_id": sess.session_id, "status": sess.status }),
            );
            Ok(json!({ "session": sess }))
        }
        "agents.complete_activity" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let summary = p.get("summary").and_then(|v| v.as_str()).map(|s| s.to_string());
            let prog = p.get("progress_pct").and_then(|v| v.as_f64()).map(|n| n as f32);
            let sess = host
                .bridge_mut()
                .sessions
                .complete_activity(sid, summary, prog)
                .map_err(|_| BridgeError::not_found(format!("Agent session '{}' not found", sid)))?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "completed",
                json!({ "session_id": sess.session_id }),
            );
            Ok(json!({ "session": sess }))
        }
        "agents.fail_activity" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let err_msg = p.get("error").and_then(|v| v.as_str()).unwrap_or("Failed").to_string();
            let sess = host
                .bridge_mut()
                .sessions
                .fail_activity(sid, err_msg)
                .map_err(|_| BridgeError::not_found(format!("Agent session '{}' not found", sid)))?;
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "failed",
                json!({ "session_id": sess.session_id }),
            );
            Ok(json!({ "session": sess }))
        }
        "agents.unregister" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            if !host.bridge_mut().sessions.unregister(sid) {
                return Err(BridgeError::not_found(format!("Agent session '{}' not found", sid)));
            }
            host.notify_ui_dirty();
            host.bridge_mut().events.emit(
                BridgeEventKind::AgentActivityChanged,
                "unregistered",
                json!({ "session_id": sid }),
            );
            Ok(json!({ "unregistered": sid }))
        }
        "agents.list" => {
            let list = &host.bridge().sessions.sessions;
            Ok(json!({ "count": list.len(), "sessions": list }))
        }
        "agents.heartbeat" => {
            let sid = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let sess = host
                .bridge_mut()
                .sessions
                .heartbeat(sid)
                .map_err(|_| BridgeError::not_found(format!("Agent session '{}' not found", sid)))?;
            Ok(json!({ "session": sess }))
        }

        // --- Notifications & Activities ---
        "notifications.send" | "notifications.update" | "activities.create" | "activities.update" => {
            let rate = host.cfg().ai_bridge.rate_limit_per_10s;
            if !host.bridge_mut().check_notification_rate_limit(cid, rate) {
                return Err(BridgeError::rate_limited(
                    "Notification rate limit exceeded; coalesce updates using coalesce_key/key",
                ));
            }
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let subtitle = p.get("subtitle").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let key = p
                .get("coalesce_key")
                .or_else(|| p.get("key"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let app_name = p
                .get("app_name")
                .and_then(|v| v.as_str())
                .unwrap_or("AI Bridge")
                .to_string();
            let is_activity = method.starts_with("activities.");
            let kind = if is_activity {
                SysNotifyKind::DownloadProgress
            } else {
                match p.get("priority").and_then(|v| v.as_str()) {
                    Some("critical") => SysNotifyKind::ThermalWarning,
                    Some("background") => SysNotifyKind::DownloadProgress,
                    _ => SysNotifyKind::AppToast,
                }
            };
            let mut ev = SmartActivityEvent::simple(kind, key, title.clone(), subtitle);
            ev.app_name = Some(app_name);
            ev.level = p.get("progress").and_then(|v| v.as_f64()).map(|n| n.clamp(0.0, 1.0) as f32);
            ev.duration_ms_override = p.get("duration_ms").and_then(|v| v.as_u64());
            ev.is_ongoing = is_activity
                || p.get("ongoing").and_then(|v| v.as_bool()).unwrap_or(false);
            host.push_notification_event(ev);
            host.bridge_mut().events.emit(
                BridgeEventKind::NotificationEvent,
                method,
                json!({ "title": title }),
            );
            Ok(json!({ "sent": true, "title": title }))
        }
        "notifications.dismiss" => {
            let key = p.get("coalesce_key").and_then(|v| v.as_str()).unwrap_or("");
            let dismissed = if key.is_empty() {
                host.dismiss_active_notification()
            } else {
                host.cancel_notification_key(key)
            };
            Ok(json!({ "dismissed": dismissed }))
        }
        "notifications.list" => {
            let act = host.activity();
            let active = act.notification.as_ref().map(|n| {
                json!({
                    "title": n.title,
                    "subtitle": n.subtitle,
                    "coalesce_key": n.coalesce_key,
                    "grouped_count": n.grouped_count,
                    "is_ongoing": n.is_ongoing
                })
            });
            let history: Vec<Value> = act
                .notif_history
                .iter()
                .map(|h| {
                    json!({
                        "app_name": h.app_name,
                        "title": h.title,
                        "subtitle": h.subtitle,
                        "arrival_time": h.arrival_time,
                        "grouped_count": h.grouped_count
                    })
                })
                .collect();
            Ok(json!({
                "active": active,
                "queued_count": act.notif_queue.len(),
                "history": history
            }))
        }
        "activities.complete" => {
            let key = p.get("key").and_then(|v| v.as_str()).unwrap_or("");
            let cancelled = host.cancel_notification_key(key);
            if let Some(title) = p.get("title").and_then(|v| v.as_str()) {
                let sub = p.get("subtitle").and_then(|v| v.as_str()).unwrap_or("Completed");
                let mut ev = SmartActivityEvent::simple(
                    SysNotifyKind::FocusComplete,
                    format!("{}_done", key),
                    title,
                    sub,
                );
                ev.app_name = Some("AI Bridge".into());
                host.push_notification_event(ev);
            }
            Ok(json!({ "completed": true, "cleared_ongoing": cancelled }))
        }

        // --- Additional Modules ---
        "calendar.list" => {
            let cal = host.activity_mut().hub.calendar_mut();
            cal.ensure_loaded();
            let y = p.get("year").and_then(|v| v.as_i64()).map(|n| n as i32);
            let m = p.get("month").and_then(|v| v.as_u64()).map(|n| n as u32);
            let d = p.get("day").and_then(|v| v.as_u64()).map(|n| n as u32);
            let events: Vec<_> = cal
                .events
                .iter()
                .filter(|e| {
                    y.map(|yv| e.year == yv).unwrap_or(true)
                        && m.map(|mv| e.month == mv).unwrap_or(true)
                        && d.map(|dv| e.day == dv).unwrap_or(true)
                })
                .cloned()
                .collect();
            Ok(json!({ "today": cal.today, "events": events }))
        }
        "calendar.create" => {
            let y = p.get("year").and_then(|v| v.as_i64()).unwrap_or(2026) as i32;
            let m = p.get("month").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let d = p.get("day").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let tm = p.get("time_hhmm").and_then(|v| v.as_str()).unwrap_or("09:00");
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let id = host
                .activity_mut()
                .hub
                .calendar_mut()
                .add_event(y, m, d, tm, title)
                .ok_or_else(|| BridgeError::invalid_input("Event title cannot be empty"))?;
            host.notify_ui_dirty();
            Ok(json!({ "id": id }))
        }
        "calendar.delete" => {
            let id = req_u64(p, "id")?;
            let cal = host.activity_mut().hub.calendar_mut();
            cal.ensure_loaded();
            let before = cal.events.len();
            cal.events.retain(|e| e.id != id);
            if cal.events.len() == before {
                return Err(BridgeError::not_found(format!("Calendar event {} not found", id)));
            }
            cal.save();
            host.notify_ui_dirty();
            Ok(json!({ "deleted": id }))
        }
        "calculator.evaluate" => {
            let expr = p.get("expression").and_then(|v| v.as_str()).unwrap_or("");
            let res = {
                let calc = host.activity_mut().hub.calculator_mut();
                calc.expr = expr.to_string();
                calc.commit_eval();
                if let Some(ref err) = calc.error {
                    return Err(BridgeError::invalid_input(err.clone()));
                }
                calc.result.clone()
            };
            host.notify_ui_dirty();
            Ok(json!({ "expression": expr, "result": res }))
        }
        "calculator.history" => {
            let calc = host.activity_mut().hub.calculator_mut();
            let items: Vec<Value> = calc
                .history
                .iter()
                .map(|h| json!({"expr": h.expr, "result": h.result}))
                .collect();
            Ok(json!({ "history": items }))
        }
        "clipboard.list" => {
            let persist = host.cfg().hub.clipboard_persist;
            let cb = host.activity_mut().hub.clipboard_mut();
            cb.ensure_loaded(persist);
            let entries: Vec<_> = cb.entries.iter().cloned().collect();
            Ok(json!({ "count": entries.len(), "entries": entries }))
        }
        "clipboard.read_current" => {
            if crate::modules::hub::clipboard::is_foreground_app_sensitive(
                &host.cfg().hub.clipboard_sensitive_apps,
            ) {
                return Err(BridgeError::permission_denied(
                    "Clipboard read blocked while sensitive password/secret application is focused",
                ));
            }
            let text = read_text_from_clipboard();
            Ok(json!({ "text": text }))
        }
        "clipboard.write" => {
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            if !write_text_to_clipboard(text) {
                return Err(BridgeError::internal("Failed to write to Windows clipboard"));
            }
            let hub_cfg = host.cfg().hub.clone();
            host.activity_mut().hub.clipboard_mut().push_text(
                text.to_string(),
                hub_cfg.clipboard_limit,
                hub_cfg.clipboard_expiry_hours,
                hub_cfg.clipboard_persist,
            );
            host.notify_ui_dirty();
            Ok(json!({ "written": true }))
        }
        "translator.translate" => {
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let lang = p.get("target_lang").and_then(|v| v.as_str());
            host.translate_text(text, lang)
                .map_err(BridgeError::invalid_input)
        }
        "world_clock.list" => {
            let h24 = host.cfg().hub.clock_24h;
            let snaps = host.activity_mut().hub.world_clock_mut().snapshots(h24);
            let out: Vec<Value> = snaps
                .into_iter()
                .map(|s| json!({"key": s.key_name, "label": s.label, "time": s.time_str, "date": s.date_str, "is_day": s.is_day, "is_local": s.is_local}))
                .collect();
            Ok(json!({ "clocks": out }))
        }
        "world_clock.toggle_zone" => {
            let key = p.get("zone_key").and_then(|v| v.as_str()).unwrap_or("");
            host.activity_mut().hub.world_clock_mut().toggle_zone(key);
            host.notify_ui_dirty();
            Ok(json!({ "active_keys": host.activity_mut().hub.world_clock_mut().active_keys }))
        }
        "color_picker.get" => {
            let cp = host.activity_mut().hub.color_picker_mut();
            cp.ensure_loaded();
            Ok(json!({
                "current": {
                    "hex": cp.preview_color.hex(),
                    "rgb": cp.preview_color.rgb_str(),
                    "hsl": cp.preview_color.hsl_str()
                },
                "history": cp.history.iter().map(|c| c.hex()).collect::<Vec<_>>()
            }))
        }
        "color_picker.set" => {
            let hex = p.get("hex").and_then(|v| v.as_str()).unwrap_or("");
            let (out_hex, out_rgb) = {
                let cp = host.activity_mut().hub.color_picker_mut();
                cp.ensure_loaded();
                cp.hex_input = hex.to_string();
                if !cp.apply_hex_input() {
                    return Err(BridgeError::invalid_input("Invalid hex color (use #RRGGBB or #RGB)"));
                }
                (cp.preview_color.hex(), cp.preview_color.rgb_str())
            };
            host.notify_ui_dirty();
            Ok(json!({ "hex": out_hex, "rgb": out_rgb }))
        }
        "launcher.list" => {
            let q = p.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let l = host.activity_mut().hub.launcher_mut();
            l.ensure_loaded();
            let prev_q = l.search_query.clone();
            l.search_query = q.to_string();
            let apps: Vec<Value> = l
                .filtered()
                .into_iter()
                .take(40)
                .map(|a| json!({"id": a.id, "name": a.name, "favorite": a.favorite}))
                .collect();
            l.search_query = prev_q;
            Ok(json!({ "count": apps.len(), "apps": apps }))
        }
        "launcher.launch" => {
            let id = p.get("id").and_then(|v| v.as_u64());
            let name = p.get("name").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let l = host.activity_mut().hub.launcher_mut();
            l.ensure_loaded();
            let found = l
                .apps
                .iter()
                .find(|a| {
                    id.map(|i| a.id == i).unwrap_or(false)
                        || name
                            .as_ref()
                            .map(|n| a.name.to_ascii_lowercase() == *n)
                            .unwrap_or(false)
                })
                .map(|a| (a.id, a.name.clone(), a.target.clone()));
            let Some((aid, aname, target)) = found else {
                return Err(BridgeError::not_found(
                    "Only registered Start Menu or custom Launcher apps may be launched",
                ));
            };
            let ok = l.launch(&target);
            Ok(json!({ "launched": ok, "id": aid, "name": aname }))
        }
        "file_tray.list" => {
            let items: Vec<Value> = host
                .activity()
                .file_tray
                .items
                .iter()
                .map(|it| {
                    json!({
                        "id": it.id,
                        "name": it.name,
                        "path": it.path,
                        "size_bytes": it.size_bytes,
                        "pinned": it.pinned,
                        "available": it.available
                    })
                })
                .collect();
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "file_tray.stage" => {
            let paths = str_array(p.get("paths"));
            for path in &paths {
                if !Path::new(path).exists() {
                    return Err(BridgeError::not_found(format!("Path does not exist: {}", path)));
                }
            }
            let added = host.stage_shelf_paths(&paths);
            host.notify_ui_dirty();
            Ok(json!({ "staged": added, "total": host.activity().file_tray.items.len() }))
        }
        "file_tray.remove" => {
            let id = req_u64(p, "id")?;
            if !host.remove_shelf_item(id) {
                return Err(BridgeError::not_found(format!("Shelf item {} not found", id)));
            }
            host.notify_ui_dirty();
            Ok(json!({ "removed": id }))
        }
        "taskbar.get_state" => {
            let tb_cfg = host.cfg().taskbar.clone();
            let tb = host.taskbar_state();
            let items: Vec<Value> = tb
                .items
                .iter()
                .map(taskbar_item_json)
                .collect();
            Ok(json!({
                "mode": tb_cfg.mode,
                "visibility": tb_cfg.visibility,
                "alignment": tb_cfg.alignment,
                "height_px": tb_cfg.height_px,
                "items": items
            }))
        }
        "taskbar.set_mode" => {
            if let Some(m) = p.get("mode").and_then(|v| v.as_str()) {
                host.cfg_mut().taskbar.mode = match m {
                    "disabled" => TaskbarOperatingMode::Disabled,
                    "companion" => TaskbarOperatingMode::Companion,
                    "replacement" => TaskbarOperatingMode::Replacement,
                    _ => return Err(BridgeError::invalid_input("Invalid taskbar mode")),
                };
            }
            if let Some(v) = p.get("visibility").and_then(|v| v.as_str()) {
                host.cfg_mut().taskbar.visibility = match v {
                    "always_visible" => TaskbarVisibilityMode::AlwaysVisible,
                    "auto_hide" => TaskbarVisibilityMode::AutoHide,
                    "intelligent_hide" => TaskbarVisibilityMode::IntelligentHide,
                    "fullscreen_hide" => TaskbarVisibilityMode::FullscreenHide,
                    _ => return Err(BridgeError::invalid_input("Invalid taskbar visibility")),
                };
            }
            host.sync_taskbar();
            host.notify_config_changed(true);
            Ok(json!({ "mode": host.cfg().taskbar.mode, "visibility": host.cfg().taskbar.visibility }))
        }
        "taskbar.activate_window" => {
            let hwnd = p.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            if hwnd == 0 {
                return Err(BridgeError::invalid_input("Invalid hwnd"));
            }
            activate_or_toggle_window(hwnd);
            Ok(json!({ "activated_hwnd": hwnd }))
        }
        "hub.get_state" => {
            let hub_cfg = host.cfg().hub.clone();
            let (done, total) = host.activity_mut().hub.tasks_mut().stats();
            let notes_count = {
                let nm = host.activity_mut().hub.notes_mut();
                nm.ensure_loaded();
                nm.notes.len()
            };
            Ok(json!({
                "expanded": host.activity().expanded,
                "active_tab": format!("{:?}", host.activity().active_tab),
                "active_tool": host.activity().hub.active_tool.map(|t| format!("{:?}", t)),
                "enabled_tools": hub_cfg.enabled_tools().iter().map(|t| t.label()).collect::<Vec<_>>(),
                "pinned_tools": hub_cfg.pinned_tools.iter().map(|t| t.label()).collect::<Vec<_>>(),
                "counters": {
                    "notes": notes_count,
                    "tasks_done": done,
                    "tasks_total": total,
                    "notifications": host.activity().notif_history.len()
                }
            }))
        }
        "hub.open_tool" => {
            let t_str = p.get("tool").and_then(|v| v.as_str()).unwrap_or("");
            let tool = parse_tool_id(t_str)
                .ok_or_else(|| BridgeError::invalid_input(format!("Unknown hub tool '{}'", t_str)))?;
            let hub_cfg = host.cfg().hub.clone();
            host.activity_mut().hub.open_tool(tool, None, &hub_cfg);
            if p.get("expand_island").and_then(|v| v.as_bool()).unwrap_or(true) {
                host.activity_mut().expanded = true;
                host.activity_mut().active_tab = ActivityKind::Productivity;
            }
            host.notify_ui_dirty();
            Ok(json!({ "opened": tool.label() }))
        }
        "hub.close_tool" => {
            host.activity_mut().hub.close_tool_immediate();
            host.notify_ui_dirty();
            Ok(json!({ "closed": true }))
        }
        "hub.search" => {
            let q = p.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let hub_cfg = host.cfg().hub.clone();
            let hub = &mut host.activity_mut().hub;
            hub.search_mut().query = q.to_string();
            hub.refresh_search(&hub_cfg);
            let hits: Vec<Value> = hub
                .search
                .as_ref()
                .map(|s| {
                    s.last_hits
                        .iter()
                        .map(|h| json!({"title": h.title, "subtitle": h.subtitle, "badge": h.badge}))
                        .collect()
                })
                .unwrap_or_default();
            Ok(json!({ "count": hits.len(), "hits": hits }))
        }
        "system.open_settings" => {
            let cat = p.get("category").and_then(|v| v.as_str());
            host.open_settings_window(cat);
            Ok(json!({ "opened": true, "category": cat }))
        }
        _ => Err(BridgeError::not_found(format!("Unimplemented tool '{}'", method))),
    }
}

fn build_state_summary(host: &mut dyn BridgeHostContext) -> Value {
    let (done, total) = host.activity_mut().hub.tasks_mut().stats();
    let notes_count = {
        let nm = host.activity_mut().hub.notes_mut();
        nm.ensure_loaded();
        nm.notes.len()
    };
    let act = host.activity();
    json!({
        "expanded": act.expanded,
        "active_tab": format!("{:?}", act.active_tab),
        "user_hidden": act.user_hidden,
        "gaming_hidden": act.gaming_hidden,
        "media": {
            "active": act.media.active,
            "title": act.media.title,
            "artist": act.media.artist,
            "is_playing": act.media.clock.is_playing()
        },
        "focus": {
            "state": format!("{:?}", act.timer.state),
            "mode": format!("{:?}", act.timer.mode),
            "remaining_seconds": act.timer.seconds,
            "today_sessions": act.timer.today_sessions
        },
        "counters": {
            "notes": notes_count,
            "tasks_completed": done,
            "tasks_total": total,
            "file_tray": act.file_tray.items.len(),
            "notifications_history": act.notif_history.len(),
            "active_agents": host.bridge().sessions.active_island_sessions().len(),
            "custom_widgets": host.bridge().widgets.visible_widgets().len()
        }
    })
}

fn focus_state_json(host: &dyn BridgeHostContext) -> Value {
    let t = &host.activity().timer;
    let f = host.focus();
    json!({
        "state": format!("{:?}", t.state),
        "mode": format!("{:?}", t.mode),
        "remaining_seconds": t.seconds,
        "total_seconds": t.total_seconds,
        "completed_in_cycle": t.completed_in_cycle,
        "sessions_per_cycle": t.sessions_per_cycle,
        "today_sessions": t.today_sessions,
        "today_focus_seconds": t.today_focus_seconds,
        "dnd_enabled": t.dnd_enabled,
        "active_routine": f.active_routine(),
        "linked_task_id": t.linked_task_id,
        "linked_note_id": t.linked_note_id,
        "presets": f.presets(),
        "routines": f.routines()
    })
}

fn sysmon_overview_json(s: &SysMonSample) -> Value {
    json!({
        "cpu": { "name": s.cpu_name, "cores": s.cpu_cores, "usage_pct": s.cpu_pct, "freq_ghz": s.cpu_freq_ghz, "temp_c": s.cpu_temp_c },
        "gpu": { "name": s.gpu_name, "present": s.gpu_present, "sleeping": s.gpu_sleeping, "usage_pct": s.gpu_pct, "temp_c": s.gpu_temp_c },
        "ram": { "used_gb": s.ram_used_gb, "avail_gb": s.ram_avail_gb, "total_gb": s.ram_total_gb, "usage_pct": s.ram_pct },
        "disk": { "used_gb": s.disk_used_gb, "free_gb": s.disk_free_gb, "total_gb": s.disk_total_gb, "usage_pct": s.disk_pct },
        "network": { "adapter": s.net_label, "down_kbps": s.net_down_kbps, "up_kbps": s.net_up_kbps },
        "battery": { "pct": s.battery_pct, "charging": s.charging, "ac_online": s.ac_online, "power_mode": s.power_mode },
        "uptime_secs": s.uptime_secs
    })
}

fn appearance_json(host: &dyn BridgeHostContext) -> Value {
    let c = host.cfg();
    json!({
        "preset": c.preset.label(),
        "background_style": format!("{:?}", c.background_style),
        "glass_quality": c.glass_quality.label(),
        "dimensions": {
            "dormant_width": c.dormant_width,
            "dormant_height": c.dormant_height,
            "compact_width": c.compact_width,
            "compact_height": c.compact_height,
            "expanded_width": c.expanded_width,
            "expanded_height": c.expanded_height
        },
        "position": { "offset_x": c.offset_x, "offset_y": c.offset_y, "monitor_index": c.monitor_index },
        "corner_curvature": c.corner_curvature,
        "opacity": c.opacity,
        "animation_speed": c.animation_speed,
        "accent_color": c.accent_color,
        "nav_display_mode": format!("{:?}", c.hub.nav_display_mode),
        "hub_layout_mode": format!("{:?}", c.hub.layout_mode),
        "island_glass": c.island_glass,
        "taskbar_glass": c.taskbar_glass,
        "taskbar": c.taskbar,
        "auto_hide": c.auto_hide,
        "preview_active": host.bridge().appearance_preview_baseline.is_some(),
        "undo_depth": host.bridge().appearance_undo.len(),
        "custom_presets": host.bridge().appearance_presets.iter().map(|p| &p.name).collect::<Vec<_>>()
    })
}

fn apply_appearance_patch(c: &mut Config, p: &Value) -> Result<(), BridgeError> {
    let target = p.get("target").and_then(|v| v.as_str()).unwrap_or("island");
    if let Some(v) = p.get("dormant_width").and_then(|v| v.as_f64()) {
        c.dormant_width = (v as f32).clamp(60.0, 260.0);
    }
    if let Some(v) = p.get("dormant_height").and_then(|v| v.as_f64()) {
        c.dormant_height = (v as f32).clamp(14.0, 44.0);
    }
    if let Some(v) = p.get("compact_width").and_then(|v| v.as_f64()) {
        c.compact_width = (v as f32).clamp(160.0, 420.0);
    }
    if let Some(v) = p.get("compact_height").and_then(|v| v.as_f64()) {
        c.compact_height = (v as f32).clamp(26.0, 56.0);
    }
    if let Some(v) = p.get("expanded_width").and_then(|v| v.as_f64()) {
        c.expanded_width = (v as f32).clamp(360.0, 680.0);
    }
    if let Some(v) = p.get("expanded_height").and_then(|v| v.as_f64()) {
        c.expanded_height = (v as f32).clamp(120.0, 420.0);
    }
    if let Some(v) = p.get("offset_x").and_then(|v| v.as_f64()) {
        c.offset_x = (v as f32).clamp(-600.0, 600.0);
    }
    if let Some(v) = p.get("offset_y").and_then(|v| v.as_f64()) {
        c.offset_y = (v as f32).clamp(0.0, 200.0);
    }
    if let Some(v) = p.get("opacity").and_then(|v| v.as_f64()) {
        c.opacity = (v as f32).clamp(0.2, 1.0);
    }
    if let Some(v) = p.get("animation_speed").and_then(|v| v.as_f64()) {
        c.animation_speed = (v as f32).clamp(0.4, 2.2);
    }
    if let Some(arr) = p.get("accent_color").and_then(|v| v.as_array()) {
        if arr.len() == 3 {
            c.accent_color = [
                arr[0].as_u64().unwrap_or(79).min(255) as u8,
                arr[1].as_u64().unwrap_or(140).min(255) as u8,
                arr[2].as_u64().unwrap_or(255).min(255) as u8,
            ];
        }
    }
    if let Some(q) = p.get("glass_quality").and_then(|v| v.as_str()) {
        c.glass_quality = match q {
            "eco" => GlassQualityMode::Eco,
            "balanced" => GlassQualityMode::Balanced,
            "ultra" => GlassQualityMode::Ultra,
            _ => GlassQualityMode::Auto,
        };
    }
    if let Some(m) = p.get("nav_display_mode").and_then(|v| v.as_str()) {
        c.hub.nav_display_mode = if m == "icons_and_text" {
            NavDisplayMode::IconsAndText
        } else {
            NavDisplayMode::IconsOnly
        };
    }
    if let Some(l) = p.get("hub_layout_mode").and_then(|v| v.as_str()) {
        c.hub.layout_mode = if l == "list" {
            HubLayoutMode::List
        } else {
            HubLayoutMode::Grid
        };
    }
    if let Some(b) = p.get("auto_hide_enabled").and_then(|v| v.as_bool()) {
        c.auto_hide.enabled = b;
    }
    if let Some(b) = p.get("peek_visible").and_then(|v| v.as_bool()) {
        c.auto_hide.peek_visible = b;
    }
    if let Some(v) = p.get("peek_width").and_then(|v| v.as_f64()) {
        c.auto_hide.peek_width = (v as f32).clamp(40.0, 180.0);
    }
    if let Some(v) = p.get("peek_height").and_then(|v| v.as_f64()) {
        c.auto_hide.peek_height = (v as f32).clamp(4.0, 14.0);
    }
    if let Some(m) = p.get("taskbar_mode").and_then(|v| v.as_str()) {
        c.taskbar.mode = match m {
            "disabled" => TaskbarOperatingMode::Disabled,
            "companion" => TaskbarOperatingMode::Companion,
            "replacement" => TaskbarOperatingMode::Replacement,
            _ => return Err(BridgeError::invalid_input("Invalid taskbar_mode")),
        };
    }
    if let Some(v) = p.get("taskbar_visibility").and_then(|v| v.as_str()) {
        c.taskbar.visibility = match v {
            "always_visible" => TaskbarVisibilityMode::AlwaysVisible,
            "auto_hide" => TaskbarVisibilityMode::AutoHide,
            "intelligent_hide" => TaskbarVisibilityMode::IntelligentHide,
            "fullscreen_hide" => TaskbarVisibilityMode::FullscreenHide,
            _ => return Err(BridgeError::invalid_input("Invalid taskbar_visibility")),
        };
    }

    let apply_glass = |g: &mut crate::core::config::GlassAppearanceProfile| {
        if let Some(v) = p.get("transparency").and_then(|v| v.as_f64()) {
            g.transparency = v as f32;
        }
        if let Some(v) = p.get("blur_radius").and_then(|v| v.as_f64()) {
            g.blur_radius = v as f32;
        }
        if let Some(v) = p.get("refraction_intensity").and_then(|v| v.as_f64()) {
            g.refraction_intensity = v as f32;
        }
        if let Some(v) = p.get("reflection_intensity").and_then(|v| v.as_f64()) {
            g.reflection_intensity = v as f32;
        }
        if let Some(v) = p.get("specular_intensity").and_then(|v| v.as_f64()) {
            g.specular_intensity = v as f32;
        }
        if let Some(v) = p.get("chromatic_dispersion").and_then(|v| v.as_f64()) {
            g.chromatic_dispersion = v as f32;
        }
        if let Some(v) = p.get("tint_strength").and_then(|v| v.as_f64()) {
            g.tint_strength = v as f32;
        }
        if let Some(arr) = p.get("tint_color").and_then(|v| v.as_array()) {
            if arr.len() == 3 {
                g.tint_color = [
                    arr[0].as_u64().unwrap_or(238).min(255) as u8,
                    arr[1].as_u64().unwrap_or(246).min(255) as u8,
                    arr[2].as_u64().unwrap_or(255).min(255) as u8,
                ];
            }
        }
        if let Some(v) = p.get("corner_curvature").and_then(|v| v.as_f64()) {
            let fv = v as f32;
            g.corner_curvature = if fv <= 2.0 { (fv * 22.0).clamp(8.0, 38.0) } else { fv };
        }
        if let Some(v) = p.get("animation_speed").and_then(|v| v.as_f64()) {
            g.animation_speed = v as f32;
        }
        if let Some(gs) = p.get("geometry_style").and_then(|v| v.as_str()) {
            g.geometry_style = if gs == "floating" {
                GeometryStyle::Floating
            } else {
                GeometryStyle::EdgeConnected
            };
        }
        g.clamp();
    };

    if target == "island" || target == "both" {
        apply_glass(&mut c.island_glass);
        if let Some(v) = p.get("corner_curvature").and_then(|v| v.as_f64()) {
            let fv = v as f32;
            c.corner_curvature = if fv <= 2.0 { fv.clamp(0.2, 1.5) } else { (fv / 22.0).clamp(0.2, 1.5) };
        }
    }
    if target == "taskbar" || target == "both" {
        apply_glass(&mut c.taskbar_glass);
    }
    Ok(())
}

fn apply_named_preset(
    host: &mut dyn BridgeHostContext,
    name: &str,
    target: &str,
) -> Result<(), BridgeError> {
    let low = name.trim().to_ascii_lowercase().replace('_', " ");
    let glass_preset = match low.as_str() {
        "clear liquid glass" | "clear liquid" => Some(GlassMaterialPreset::ClearLiquidGlass),
        "adaptive liquid glass" | "adaptive" => Some(GlassMaterialPreset::AdaptiveLiquidGlass),
        "dark liquid glass" | "dark liquid" => Some(GlassMaterialPreset::DarkLiquidGlass),
        "frosted glass" | "frosted" => Some(GlassMaterialPreset::FrostedGlass),
        "crystal glass" | "crystal" => Some(GlassMaterialPreset::CrystalGlass),
        "native acrylic" | "acrylic" => Some(GlassMaterialPreset::NativeAcrylic),
        "pure black" => Some(GlassMaterialPreset::PureBlack),
        _ => None,
    };
    if let Some(gp) = glass_preset {
        let c = host.cfg_mut();
        if target == "island" || target == "both" {
            c.island_glass.apply_preset(gp);
            if gp == GlassMaterialPreset::PureBlack {
                c.background_style = BackgroundStyle::PureBlack;
            } else {
                c.background_style = BackgroundStyle::LiquidGlass;
            }
        }
        if target == "taskbar" || target == "both" {
            c.taskbar_glass.apply_preset(gp);
        }
        return Ok(());
    }

    let app_preset = match low.as_str() {
        "liquid glass" => Some(Preset::LiquidGlass),
        "spatial glass" => Some(Preset::SpatialGlass),
        "minimal" => Some(Preset::Minimal),
        "gaming" => Some(Preset::Gaming),
        "ultra lightweight" => Some(Preset::UltraLightweight),
        _ => None,
    };
    if let Some(ap) = app_preset {
        host.cfg_mut().apply_preset(ap);
        return Ok(());
    }

    if let Some(custom) = host
        .bridge()
        .appearance_presets
        .iter()
        .find(|pr| pr.name.eq_ignore_ascii_case(name.trim()))
        .cloned()
    {
        return apply_appearance_patch(host.cfg_mut(), &custom.patch);
    }

    Err(BridgeError::not_found(format!("Unknown appearance preset '{}'", name)))
}

fn req_u64(p: &Value, key: &str) -> Result<u64, BridgeError> {
    p.get(key)
        .and_then(|v| v.as_u64())
        .ok_or_else(|| BridgeError::invalid_input(format!("Missing integer '{}'", key)))
}

fn str_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_timer_mode(s: Option<&str>) -> TimerMode {
    match s.unwrap_or("focus").trim().to_ascii_lowercase().as_str() {
        "short_break" | "short" => TimerMode::ShortBreak,
        "long_break" | "long" => TimerMode::LongBreak,
        _ => TimerMode::Focus,
    }
}

pub fn parse_tool_id(s: &str) -> Option<ToolId> {
    match s.trim().to_ascii_lowercase().as_str() {
        "clipboard" => Some(ToolId::Clipboard),
        "notes" => Some(ToolId::Notes),
        "launcher" => Some(ToolId::Launcher),
        "search" => Some(ToolId::Search),
        "tasks" => Some(ToolId::Tasks),
        "calendar" => Some(ToolId::Calendar),
        "screenshot" => Some(ToolId::Screenshot),
        "calculator" => Some(ToolId::Calculator),
        "world_clock" => Some(ToolId::WorldClock),
        "translator" => Some(ToolId::Translator),
        "color_picker" => Some(ToolId::ColorPicker),
        "notif_center" => Some(ToolId::NotifCenter),
        _ => None,
    }
}

fn taskbar_item_json(it: &TaskbarAppItem) -> Value {
    json!({
        "display_name": it.display_name,
        "app_key": it.key,
        "pinned": it.is_pinned,
        "is_running": it.is_running(),
        "window_count": it.window_count(),
        "is_foreground": it.is_active,
        "primary_hwnd": it.active_hwnd
    })
}

/// Self-contained headless host used in unit/integration tests and isolated verification.
pub struct HeadlessBridgeHost {
    pub cfg: Config,
    pub activity: ActivityManager,
    pub focus: FocusEngine,
    pub bridge: AiBridgeState,
    pub taskbar: TaskbarState,
    pub brightness_pct: u8,
}

impl Default for HeadlessBridgeHost {
    fn default() -> Self {
        let cfg = Config::default();
        let focus = FocusEngine::load_from_path(
            &cfg,
            std::env::temp_dir().join(format!("xflot_headless_focus_{}.toml", std::process::id())),
        );
        let taskbar = TaskbarState::new(&cfg.taskbar);
        Self {
            cfg,
            activity: ActivityManager::new(),
            focus,
            bridge: AiBridgeState::new_ephemeral(),
            taskbar,
            brightness_pct: 75,
        }
    }
}

impl BridgeHostContext for HeadlessBridgeHost {
    fn cfg(&self) -> &Config { &self.cfg }
    fn cfg_mut(&mut self) -> &mut Config { &mut self.cfg }
    fn activity(&self) -> &ActivityManager { &self.activity }
    fn activity_mut(&mut self) -> &mut ActivityManager { &mut self.activity }
    fn focus(&self) -> &FocusEngine { &self.focus }
    fn focus_mut(&mut self) -> &mut FocusEngine { &mut self.focus }
    fn bridge(&self) -> &AiBridgeState { &self.bridge }
    fn bridge_mut(&mut self) -> &mut AiBridgeState { &mut self.bridge }

    fn notify_config_changed(&mut self, _persist: bool) {}
    fn notify_appearance_changed(&mut self, _persist: bool) {}
    fn notify_focus_changed(&mut self) {}
    fn notify_ui_dirty(&mut self) {}

    fn push_notification_event(&mut self, ev: SmartActivityEvent) {
        self.activity
            .push_smart_activity(ev, &self.cfg, false, false, Instant::now());
    }
    fn cancel_notification_key(&mut self, coalesce_key: &str) -> bool {
        self.activity.cancel_coalesced(coalesce_key, Instant::now())
    }
    fn dismiss_active_notification(&mut self) -> bool {
        self.activity.dismiss_active_notification(Instant::now()).is_some()
    }
    fn sample_system(&mut self, _want_processes: bool) -> SysMonSample {
        SysMonSample {
            cpu_name: "Test CPU".into(),
            cpu_cores: 8,
            cpu_pct: 12.5,
            ram_used_gb: 8.0,
            ram_avail_gb: 8.0,
            ram_total_gb: 16.0,
            ram_pct: 50.0,
            uptime_secs: 3600,
            ..Default::default()
        }
    }
    fn current_brightness_pct(&self) -> u8 { self.brightness_pct }
    fn set_current_brightness_pct(&mut self, pct: u8) { self.brightness_pct = pct; }
    fn media_get_sessions(&self) -> Vec<MediaSessionInfo> { Vec::new() }
    fn media_select_session(&self, key: &str) -> Result<MediaSessionInfo, String> {
        Err(format!("No active media session '{}'", key))
    }
    fn media_play(&self, _key: Option<&str>) -> MediaCommandOutcome {
        MediaCommandOutcome {
            ok: false,
            supported: false,
            session_key: None,
            confirmed_status: "None".into(),
            is_playing: false,
            position_ms: None,
            error: Some("No active media session".into()),
        }
    }
    fn media_pause(&self, key: Option<&str>) -> MediaCommandOutcome { self.media_play(key) }
    fn media_next(&self, key: Option<&str>) -> MediaCommandOutcome { self.media_play(key) }
    fn media_previous(&self, key: Option<&str>) -> MediaCommandOutcome { self.media_play(key) }
    fn media_seek(&self, key: Option<&str>, _pos_ms: u64) -> MediaCommandOutcome { self.media_play(key) }
    fn stage_shelf_paths(&mut self, paths: &[String]) -> usize { paths.len() }
    fn remove_shelf_item(&mut self, _id: u64) -> bool { false }
    fn pin_shelf_item(&mut self, _id: u64) -> bool { false }
    fn clear_shelf(&mut self) { self.activity.file_tray.items.clear(); }
    fn taskbar_state(&mut self) -> &mut TaskbarState { &mut self.taskbar }
    fn sync_taskbar(&mut self) {}
    fn translate_text(&mut self, text: &str, lang_code: Option<&str>) -> Result<Value, String> {
        use crate::modules::hub::translator::LangCode;
        let tr = self.activity.hub.translator_mut();
        tr.source_text = text.to_string();
        if let Some(lc) = lang_code {
            if let Some(found) = LangCode::all().into_iter().find(|l| l.code().eq_ignore_ascii_case(lc)) {
                tr.target_lang = found;
            }
        }
        let bus = crate::core::events::EventBus::new();
        tr.trigger_translate(false, &bus);
        Ok(json!({
            "source": tr.source_text,
            "target_lang": tr.target_lang.code(),
            "translated": tr.translated_text,
            "status": tr.status_msg
        }))
    }
    fn open_settings_window(&mut self, _category: Option<&str>) {}
    fn request_graceful_shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(client_id: &str, method: &str, params: Value) -> BridgeRequest {
        BridgeRequest {
            id: "1".into(),
            client: ClientIdentity {
                client_id: client_id.into(),
                client_name: Some(client_id.into()),
                client_version: Some("1.0".into()),
                transport: Some("test".into()),
            },
            method: method.into(),
            params,
        }
    }

    #[test]
    fn full_agent_workflow_permissions_and_conflict_protection() {
        let mut host = HeadlessBridgeHost::default();
        host.activity.hub.notes_mut().notes.clear();
        host.activity.hub.tasks_mut().items.clear();

        // 1. Discover tools
        let tools_resp = dispatch_request(&mut host, &req("antigravity", "tools.list", json!({})));
        assert!(tools_resp.ok);
        assert!(tools_resp.result.unwrap()["tools"].as_array().unwrap().len() >= 55);

        // 2. Least-privilege denies ungranted write & sensitive access
        let denied = dispatch_request(
            &mut host,
            &req("antigravity", "notes.create", json!({"title": "A", "content": "B"})),
        );
        assert!(!denied.ok);
        assert_eq!(denied.error.unwrap().code, "PERMISSION_DENIED");

        // Grant workspace permissions
        host.bridge.permissions.grant_workspace_defaults("antigravity");

        // 3. Create a note
        let note_resp = dispatch_request(
            &mut host,
            &req(
                "antigravity",
                "notes.create",
                json!({"title": "Sprint Plan", "content": "- Step 1", "tags": ["work"], "folder": "Eng"}),
            ),
        );
        assert!(note_resp.ok, "{:?}", note_resp.error);
        let note_id = note_resp.result.unwrap()["note"]["id"].as_u64().unwrap();

        // Protect unsaved user edit on that note
        host.activity.hub.active_tool = Some(ToolId::Notes);
        host.activity.hub.notes_mut().selected_id = Some(note_id);
        host.activity.hub.text_focus = Some(crate::modules::hub::ActiveTextTarget::NoteBody);
        host.activity.hub.user_editing_note_id = Some(note_id);
        host.activity.hub.last_user_note_edit_at = Some(Instant::now());
        let conflict = dispatch_request(
            &mut host,
            &req("antigravity", "notes.update", json!({"id": note_id, "content": "Clobber"})),
        );
        assert!(!conflict.ok);
        assert_eq!(conflict.error.unwrap().code, "CONFLICT");
        host.activity.hub.last_user_note_edit_at = None;

        // 4. Create a task
        let task_resp = dispatch_request(
            &mut host,
            &req(
                "antigravity",
                "tasks.create",
                json!({"title": "Fix rendering engine", "priority": "high", "project": "xflot"}),
            ),
        );
        assert!(task_resp.ok);
        let task_id = task_resp.result.unwrap()["task"]["id"].as_u64().unwrap();

        // 5. Configure a custom multi-stage focus routine linked to task + note
        let routine_resp = dispatch_request(
            &mut host,
            &req(
                "antigravity",
                "focus.create_routine",
                json!({
                    "name": "Study & Revise",
                    "task_id": task_id,
                    "note_id": note_id,
                    "start_now": true,
                    "stages": [
                        {"label": "Study", "mode": "focus", "minutes": 40},
                        {"label": "Break", "mode": "short_break", "minutes": 10},
                        {"label": "Revise", "mode": "focus", "minutes": 25},
                        {"label": "Break", "mode": "short_break", "minutes": 5},
                        {"label": "Practice", "mode": "focus", "minutes": 20}
                    ]
                }),
            ),
        );
        assert!(routine_resp.ok);
        assert_eq!(host.activity.timer.seconds, 40 * 60);
        assert_eq!(host.activity.timer.linked_task_id, Some(task_id));

        // 6. Modify glass appearance & verify undo restore
        let orig_blur = host.cfg.island_glass.blur_radius;
        let app_resp = dispatch_request(
            &mut host,
            &req("antigravity", "appearance.update", json!({"blur_radius": 18.0})),
        );
        assert!(app_resp.ok);
        assert!((host.cfg.island_glass.blur_radius - 18.0).abs() < 0.01);
        let undo_resp = dispatch_request(&mut host, &req("antigravity", "appearance.restore", json!({"mode": "undo"})));
        assert!(undo_resp.ok);
        assert!((host.cfg.island_glass.blur_radius - orig_blur).abs() < 0.01);

        // Stop focus before testing normal notification display (respects suppress_during_focus while running)
        let stop_resp = dispatch_request(&mut host, &req("antigravity", "focus.stop", json!({})));
        assert!(stop_resp.ok);

        // 7. Send notification
        let notif_resp = dispatch_request(
            &mut host,
            &req("antigravity", "notifications.send", json!({"title": "Build completed", "subtitle": "0 errors"})),
        );
        assert!(notif_resp.ok);
        assert!(host.activity.notification.is_some());

        // 8. Create custom widget
        let w_resp = dispatch_request(
            &mut host,
            &req(
                "antigravity",
                "widgets.create",
                json!({
                    "id": "agent-hud",
                    "title": "Build Status",
                    "root": { "kind": "status", "label": "All Green", "tone": "ok" }
                }),
            ),
        );
        assert!(w_resp.ok);

        // 9. Register & report coding progress
        let reg = dispatch_request(
            &mut host,
            &req("antigravity", "agents.register", json!({"session_id": "s1", "agent_name": "Antigravity"})),
        );
        assert!(reg.ok);
        let upd = dispatch_request(
            &mut host,
            &req(
                "antigravity",
                "agents.update_activity",
                json!({"session_id": "s1", "status": "coding", "current_task": "AI Bridge", "progress_pct": 75}),
            ),
        );
        assert!(upd.ok);

        // 10. Disconnect safely
        let disc = dispatch_request(&mut host, &req("antigravity", "bridge.disconnect", json!({})));
        assert!(disc.ok);
        assert_eq!(disc.result.unwrap()["disconnected_sessions"], 1);

        // Sensitive tool still denied without explicit grant
        let clip = dispatch_request(&mut host, &req("antigravity", "clipboard.list", json!({})));
        assert!(!clip.ok);
        assert_eq!(clip.error.unwrap().code, "PERMISSION_DENIED");
    }
}
