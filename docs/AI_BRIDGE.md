# xflot AI Bridge

**xflot AI Bridge** turns the native xflot Windows Dynamic Island & Liquid Glass Taskbar into an AI-controllable desktop productivity platform without adding an LLM runtime, API keys, webviews, or Electron. External agents provide intelligence; `xflot` provides tools, resources, shared application state, live UI synchronization, declarative Liquid Glass custom widgets, and permission-checked native execution.

---

## 1. Architecture

```
External AI Agent (Antigravity / Codex / OpenCode / Claude Code / VS Code)
        │
        │  MCP (stdio primary, or 127.0.0.1 HTTP + Bearer token)
        ▼
  xflot-cli.exe (console binary: MCP Server + CLI)
        │
        │  Native Windows Named Pipe (\\.\pipe\xflot_ai_bridge, newline-delimited JSON)
        ▼
  xflot.exe (Win32 + Direct2D / DXGI / DirectComposition)
   ├─ EventBus::BridgeDispatch -> Main UI Thread
   ├─ CommandDispatcher (single choke point + JSON Schema validation)
   ├─ PermissionManager (per-client RBAC + workspace defaults + revoke)
   ├─ Shared Application State (Notes, Tasks, FocusEngine, Media, SysMon, Appearance, Taskbar, File Shelf)
   ├─ AgentSessionManager (live island pill, split pill, expanded Agents tab, approval buttons)
   ├─ CustomWidgetEngine (declarative AST rendered in Liquid Glass; zero JS/HTML/shell)
   ├─ BridgeEventHub (bounded 256-event synchronization cursor feed)
   └─ AuditLog (bounded 200-entry tool & outcome log)
```

---

## 2. Security & Permission Model

1. **No LLM Runtime or Public Listeners**: `stdio` is the primary MCP transport. Optional local HTTP MCP binds strictly to `127.0.0.1` (`49152` by default) and rejects unauthenticated requests without `Authorization: Bearer <token>` (256-bit token generated in `%APPDATA%\xflot\bridge_token` and never exposed by any tool or resource).
2. **Per-Client Least-Privilege RBAC**:
   New MCP clients start with `ReadState` only and must be granted workspace/sensitive capabilities via **Preferences → AI Bridge** or `xflot-cli bridge grant`.
   Permissions:
   - `read_state` (default for new clients)
   - `manage_notes`
   - `manage_tasks`
   - `control_timers`
   - `control_media`
   - `customize_appearance`
   - `send_notifications`
   - `manage_widgets`
   - `agent_activities`
   - `access_staged_files` *(sensitive)*
   - `read_clipboard` *(sensitive — also blocks reads when sensitive password managers/titles are focused)*
   - `modify_system_settings` *(sensitive — volume, mute, brightness)*
   - `launch_apps` *(sensitive — only opens apps already indexed in xflot App Launcher or running taskbar windows; never executes arbitrary shell strings)*
3. **Destructive Action Guard**: `notes.delete`, `tasks.delete`, `widgets.delete`, and `file_tray.remove` require `allow_destructive` on the client policy.
4. **Conflict Protection**: `notes.update` and `notes.append` reject writes with `CONFLICT` if the user is actively typing in that note (`ActiveTextTarget::NoteBody`) or if `expected_revision` mismatches.
5. **No Code Execution in Widgets or Launcher**: Custom widgets use a strongly-typed declarative node AST (`container`, `text`, `icon`, `metric`, `status`, `progress`, `timer`, `sparkline`, `list`, `table`, `button`, `toggle`) with allowlisted `ApprovedWidgetAction`s and `VisibilityCondition`s.

---

## 3. MCP Client Configuration (Verified Formats)

Once xflot is installed globally (`xflot-setup-x64.exe` or **Settings → Installation**), the `xflot` CLI is on your `PATH` (for existing terminals, restart them or use the full installed path `bin\xflot.exe`; generate exact JSON/TOML snippets with `xflot mcp config <client>`).

### Google Antigravity (`~/.gemini/config/mcp_config.json` or `<workspace>/.agents/mcp_config.json`)
```json
{
  "mcpServers": {
    "xflot": {
      "command": "xflot",
      "args": ["mcp", "serve", "--client", "antigravity"]
    }
  }
}
```

### OpenAI Codex (`~/.codex/config.toml`)
```toml
[mcp_servers.xflot]
command = "xflot"
args = ["mcp", "serve", "--client", "codex"]
```

### OpenCode (`~/.config/opencode/opencode.jsonc` or `./opencode.json`)
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "xflot": {
        "type": "local",
        "command": ["xflot", "mcp", "serve", "--client", "opencode"]
      }
    }
  }
}
```

### Claude Code (`.mcp.json` or CLI)
```json
{
  "mcpServers": {
    "xflot": {
      "type": "stdio",
      "command": "xflot",
      "args": ["mcp", "serve", "--client", "claude-code"]
    }
  }
}
```
Or via CLI:
```powershell
claude mcp add --transport stdio xflot -- xflot mcp serve --client claude-code
```

### VS Code MCP Client (`.vscode/mcp.json`)
```json
{
  "servers": {
    "xflot": {
      "type": "stdio",
      "command": "xflot",
      "args": ["mcp", "serve", "--client", "vscode"]
    }
  }
}
```

---

## 4. MCP Resources

All resources return `application/json`:

| URI | Description |
| --- | --- |
| `xflot://state` | Island state, active modules, focus summary, media summary, and counters |
| `xflot://notes` | All Markdown notes with tags, folders, and revisions |
| `xflot://tasks` | All tasks, subtasks, projects, priorities, due dates |
| `xflot://focus` | Authoritative `FocusEngine` state, presets, routines, and daily counters |
| `xflot://media` | Active Windows GSMTC media sessions and transport capabilities |
| `xflot://system` | CPU, GPU (without waking sleeping dGPUs), RAM, Disk, Network, Battery, Uptime |
| `xflot://appearance` | Liquid Glass parameters, dimensions, taskbar, auto-hide, Edge Peek |
| `xflot://widgets` | Custom declarative Liquid Glass widgets |
| `xflot://agents` | Active and recent AI agent sessions |
| `xflot://events` | Recent synchronization domain events |

---

## 5. MCP Tool Reference

### Bridge, State & Synchronization
- `state.get`, `bridge.status`, `bridge.audit`, `bridge.disconnect`, `events.poll`

### Notes
- `notes.list`, `notes.get`, `notes.create`, `notes.update`, `notes.delete`, `notes.search`, `notes.append`, `notes.organize`, `notes.export`

### Tasks & Projects
- `tasks.list`, `tasks.create`, `tasks.update`, `tasks.complete`, `tasks.delete`, `tasks.reorder`, `tasks.create_project`, `tasks.set_priority`, `tasks.set_due_date`

### Focus Timer & Multi-Stage Routines (`FocusEngine`)
- `focus.get_state`, `focus.start`, `focus.pause`, `focus.resume`, `focus.reset`, `focus.stop`, `focus.create_preset`, `focus.update_preset`, `focus.create_routine`, `focus.get_statistics`

### Media Control (Windows GSMTC & Core Audio)
- `media.get_sessions`, `media.get_state`, `media.select_session`, `media.play`, `media.pause`, `media.next`, `media.previous`, `media.seek`, `media.set_volume`, `media.mute`

### System Monitoring & Controls (`SysMonSampler`)
- Read-only: `system.get_overview`, `system.get_cpu`, `system.get_gpu`, `system.get_ram`, `system.get_disk`, `system.get_network`, `system.get_battery`, `system.get_processes`, `system.get_uptime`, `system.get_hardware`
- Permission-controlled (`modify_system_settings`): `system.set_volume`, `system.set_brightness`

### Appearance & Layout Customization
- `appearance.get`, `appearance.update`, `appearance.preview`, `appearance.create_preset`, `appearance.apply_preset`, `appearance.restore`

### Custom Declarative Liquid Glass Widgets
- `widgets.create`, `widgets.update`, `widgets.delete`, `widgets.list`, `widgets.show`, `widgets.hide`

### AI Agent Live Activities
- `agents.register`, `agents.update_activity`, `agents.complete_activity`, `agents.fail_activity`, `agents.unregister`, `agents.list`, `agents.heartbeat`

### Notifications & Coalesced Activities
- `notifications.send`, `notifications.update`, `notifications.dismiss`, `notifications.list`, `activities.create`, `activities.update`, `activities.complete`

### Additional Hub, Taskbar & File Shelf Tools
- Calendar: `calendar.list`, `calendar.create`, `calendar.delete`
- Calculator: `calculator.evaluate`, `calculator.history`
- Clipboard (`read_clipboard`): `clipboard.list`, `clipboard.read_current`, `clipboard.write`
- Translator: `translator.translate`
- World Clock: `world_clock.list`, `world_clock.toggle_zone`
- Color Picker: `color_picker.get`, `color_picker.set`
- App Launcher: `launcher.list`, `launcher.launch` (`launch_apps`)
- File Shelf (`access_staged_files`): `file_tray.list`, `file_tray.stage`, `file_tray.remove`
- Liquid Glass Taskbar: `taskbar.get_state`, `taskbar.set_mode`, `taskbar.activate_window` (`launch_apps`)
- Productivity Hub navigation/search: `hub.get_state`, `hub.open_tool`, `hub.close_tool`, `hub.search`

---

## 6. Global CLI (`xflot` / `xflot-cli.exe`) Examples

```powershell
# Lifecycle, diagnostics, and global installation
xflot doctor
xflot start
xflot status --json
xflot settings
xflot tools list

# Grant workspace permissions & generate/configure MCP clients
xflot bridge grant --client antigravity --workspace
xflot mcp config codex
xflot mcp serve --client claude-code
xflot mcp serve --http 127.0.0.1:49152

# Direct CLI scripting (human-readable or --json)
xflot --json status
xflot notes create --title "Daily Log" --content "- Implemented pipe IPC" --tags "work" --folder "Eng"
xflot tasks add --title "Verify release build" --priority high --project "xflot"
xflot focus start --minutes 40
xflot notify --title "Build Complete" --subtitle "Zero warnings"
xflot call widgets.list
```
