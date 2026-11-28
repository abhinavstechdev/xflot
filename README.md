# xflot — Native Optical Liquid Glass Dynamic Island & AI Productivity Hub for Windows 10 & 11

**xflot** is an ultra-lightweight, native Windows Dynamic Island, Liquid Glass Taskbar, Productivity Hub, and local-first **AI Bridge + MCP Server**, written in Rust directly on Win32, DXGI, Direct2D, DirectWrite, DirectComposition, and HLSL shaders—zero Electron, zero WebView2, zero bundled LLM runtime.

---

## Highlights

- **Zero-WebView, Zero-Electron**: Native `IDCompositionVisual` + `IDXGISwapChain1` (`DXGI_ALPHA_MODE_PREMULTIPLIED`) with `WS_EX_NOREDIRECTIONBITMAP`.
- **Optical Liquid Glass Engine**: Runtime-loaded HLSL refraction, blur, and glass shaders (`shaders/*.hlsl`) with live studio presets and Adaptive Quality.
- **Zero-Render Idle**: Pauses rendering immediately once spring physics settle (`0%` GPU, `< 0.1%` CPU).
- **Liquid Physics & Water-Droplet Split Island**: Interruptible damped spring solver with cubic-Bézier metaball droplet separation.
- **Productivity Hub & System Integrations**:
  - **Media (GSMTC)**: Spotify, Chrome/Edge/YouTube, Windows Media Player album art and transport controls.
  - **Notes, Tasks & Focus Engine**: Persistent Markdown notes (folders, tags, conflict protection), structured tasks/projects, and multi-stage Focus/Pomodoro routines.
  - **System & Controls**: CoreAudio volume/mute, CPU/GPU/RAM/Disk/Network/Battery telemetry (dGPU wake-safe), File Shelf drag-and-drop tray, App Launcher, Clipboard history, Color Picker, World Clock, Calculator, and Automatic Gaming Mode.
- **Global Windows Installer & `xflot` CLI**: Standalone Dark Liquid Glass installer (`xflot-setup-x64.exe`), safe registry `PATH` management, atomic in-place updates & rollback, SHA-256 manifest verification, and built-in **Settings → Installation** page.
- **AI Bridge & Local MCP Server**: Native Named Pipe IPC (`\\.\pipe\xflot_ai_bridge`), per-client RBAC permissions, declarative Liquid Glass custom widgets, stdio + authenticated loopback HTTP MCP server, and safe 1-click config integration for **Google Antigravity**, **OpenAI Codex**, **OpenCode**, **Claude Code**, and **VS Code**.

---

## 1. Windows Installation Guide

### Recommended: Standalone Installer (`xflot-setup-x64.exe`)

Download **`xflot-setup-x64.exe`** from the latest GitHub Release and run it directly:

1. **Choose Installation Scope**:
   - **Current User *(Recommended default)*** — Installs to `%LOCALAPPDATA%\Programs\xflot`. No UAC / Administrator prompt required.
   - **All Users** — Installs to `%ProgramFiles%\xflot` and modifies System `PATH`. Requests Administrator privileges (`runas`) **only** for setup/uninstall; the main `xflot.exe` application never runs permanently elevated.
2. **Optional Features**:
   - Add CLI directory (`<install_dir>\bin`) to Windows `PATH` (preserves all existing `PATH` entries, spaces, and registry types).
   - Start with Windows (`Run` key, single-instance safe).
   - Start Menu shortcut & Desktop shortcut.
   - Windows Settings → Apps uninstall registration.
   - Launch `xflot` immediately after install.
3. **Interactive Upgrade / Repair / Downgrade Protection**:
   - Re-running `xflot-setup-x64.exe` automatically inspects `install-manifest.json` and compares both semver and monotonic `build_number`:
     - **Newer build available**: Shows **Update** (gracefully shuts down running `xflot.exe`, snapshots `.backup_prev`, stages & swaps binaries atomically, preserves `%APPDATA%\xflot\`, verifies SHA-256, and restarts `xflot.exe`).
     - **Same build / corrupted files**: Offers **Repair** using verified embedded payloads.
     - **Older installer**: Blocks silent downgrade unless explicitly confirmed (`--allow-downgrade`).

### Silent / Scripted Installer Flags (`xflot-setup-x64.exe`)

```powershell
# Default Current User quiet install + launch
.\xflot-setup-x64.exe --quiet --launch

# Quiet install with startup & Desktop shortcut
.\xflot-setup-x64.exe --quiet --startup --desktop

# All Users quiet install (triggers UAC if not already elevated)
.\xflot-setup-x64.exe --quiet --all-users

# Custom install directory
.\xflot-setup-x64.exe --quiet --dir "D:\Apps\xflot"

# Quiet uninstall (preserves %APPDATA%\xflot user data by default)
"%LOCALAPPDATA%\Programs\xflot\xflot-uninstall.exe" --uninstall --quiet

# Quiet uninstall including user data deletion
"%LOCALAPPDATA%\Programs\xflot\xflot-uninstall.exe" --uninstall --quiet --remove-data
```

Additional flags: `--no-path`, `--no-start-menu`, `--repair`, `--allow-downgrade`, `--from <package_dir>`.

### Installed Directory & User Data Separation

| Path | Purpose | Preserved on Update / Uninstall? |
| :--- | :--- | :--- |
| `<install_dir>\xflot.exe` | Main Dynamic Island + Taskbar GUI host | Replaced cleanly / removed on uninstall |
| `<install_dir>\bin\xflot.exe` | Lightweight global CLI & MCP server (on `PATH`) | Replaced cleanly / removed on uninstall |
| `<install_dir>\bin\xflot-cli.exe` | Compatibility alias executable | Replaced cleanly / removed on uninstall |
| `<install_dir>\shaders\*.hlsl` | Liquid Glass HLSL shaders | Verified & restored via `repair` |
| `<install_dir>\icons\xflot.ico` | Application icon | Verified & restored via `repair` |
| `<install_dir>\resources\` | `AI_BRIDGE.md` & `BUILD_META.json` | Verified & restored via `repair` |
| `<install_dir>\xflot-uninstall.exe` | Standalone maintenance / uninstaller binary | Self-cleans on uninstall |
| `<install_dir>\install-manifest.json` | File list + SHA-256 checksums + build history | Replaced on update |
| `%APPDATA%\xflot\` | Notes, tasks, focus state, presets, widgets, config, AI permissions | **Always preserved** (unless `--remove-data`) |

> **Note:** After the first installation adds `<install_dir>\bin` to `PATH`, restart any already-open terminal windows (or open a new PowerShell/Command Prompt) so they pick up the updated environment.

---

## 2. Settings → Installation Page

Open xflot Settings (`xflot settings --tab installation` or tray/island gear icon → **Install**) to inspect and manage your installation live inside the app:

- **Status & Metadata**: Shows installation scope, installed version & build (`v0.2.1 · Build N`), running build, available GitHub Release (`Stable` or `Development`), SHA-256 integrity, CLI `PATH`, MCP readiness, and Windows Startup status.
- **Update Preferences**:
  - **Automatically check for updates** (enabled by default; checks at startup + configurable frequency: `Startup`, `1h`, `6h`, `24h`, `3d`, `Manual`) without blocking the UI thread.
  - **Automatically download updates** & **Automatically install updates** (confirmation required by default unless auto-install is explicitly enabled).
  - **Notify when update available** (triggers temporary Dynamic Island toast with one-click **Update** chip + live download progress bar + post-restart **Update Completed** notification).
  - **Release Channel**: Switch cleanly between **Stable** (recommended production releases) and **Development** (`dev-latest` CI builds); xflot never silently switches channels.
  - **Skip This Version** & built-in **Release Notes** viewer.
- **Lifecycle Actions**: **Check Updates**, **Download & Update**, **Cancel Download**, **Install Globally**, **Repair**, **Rollback to Previous Build**, **Uninstall** (preserving `%APPDATA%\xflot\` user data by default), **Add / Remove PATH**, **Open Folder**, **Copy Path**, and **Run Doctor**.
- **AI Client Integration**: Auto-detects **Google Antigravity**, **OpenAI Codex**, **OpenCode**, **Claude Code**, and **VS Code MCP**, previews config diffs, tests stdio MCP roundtrips, and requires explicit **`Authorize Edit`** confirmation before modifying any client config (while preserving existing servers/settings and creating `.bak` backups).

---

## 3. Global `xflot` CLI Reference

Once installed globally, `xflot` works from any directory (`C:\`, Desktop, Documents, paths with spaces, external drives) without launching duplicate GUI instances. Every command supports `--json`, `--client <id>`, and `--pipe <name>`.

### Lifecycle, Installation & Diagnostics

```powershell
xflot                                  # Print compact installation & runtime status (or help)
xflot --version                        # Print CLI + installed version, build number, commit, timestamp
xflot --help                           # Show global CLI usage
xflot <command> --help                 # Show command-specific help

xflot doctor                           # Run 11-point install, PATH, SHA-256, GPU DLL, IPC & MCP diagnostics
xflot status                           # Query live island state, focus timer, media & counters via IPC
xflot start                            # Launch xflot.exe detached if not already running
xflot stop                             # Gracefully shut down running xflot.exe via IPC
xflot restart                          # Restart xflot.exe cleanly
xflot settings                         # Open xflot Settings window (supports --tab installation)

xflot install [--all-users] [--dir <path>] [--startup] [--desktop] [--launch]
xflot update --check [--json]          # Check GitHub Releases (native WinHTTP + ETag)
xflot update --download [--json]       # Download & verify SHA-256 + PE + Authenticode
xflot update --install [--allow-downgrade] [--json]
xflot update --channel stable|dev      # Switch release channel without auto-switching users
xflot update --status [--json]         # Inspect installed/cached update state & preferences
xflot update --rollback [--json]       # Roll back to previous verified build
xflot update [--from <dir>]            # Apply local staged package
xflot repair [--from <dir>]            # Restore corrupted/missing binaries, shaders & icons
xflot rollback                         # Roll back to .backup_prev previous build
xflot uninstall [--remove-data]
```

**CLI Exit Codes:**
- `0` — Success
- `1` — Runtime / IPC connection or operation failure
- `2` — Invalid CLI arguments or schema input error
- `3` — Administrator privileges / elevation required (`AllUsers` scope)
- `4` — Missing installation or candidate package

### Productivity, Media, Appearance & Hub Commands

```powershell
# Notes
xflot notes list [--folder <name>] [--tag <tag>]
xflot notes get --id <id>
xflot notes create --content "<markdown>" [--title "<title>"] [--folder <f>] [--tags "a,b"]
xflot notes update --id <id> [--title "<title>"] [--content "<markdown>"]
xflot notes append --id <id> --text "<markdown>"
xflot notes search --query "<text>"
xflot notes export --id <id> [--format markdown|json]
xflot notes delete --id <id>

# Tasks
xflot tasks list
xflot tasks add --title "<title>" [--priority low|medium|high|urgent] [--project <name>] [--due-date YYYY-MM-DD] [--due-time HH:MM]
xflot tasks complete --id <id>
xflot tasks priority --id <id> --priority <level>
xflot tasks due --id <id> [--due-date YYYY-MM-DD] [--due-time HH:MM]
xflot tasks create-project --name "<project>"
xflot tasks delete --id <id>

# Focus / Pomodoro
xflot focus state
xflot focus start [--minutes <n>] [--mode focus|short_break|long_break] [--preset <id>] [--routine <id>] [--task-id <id>] [--note-id <id>]
xflot focus pause
xflot focus resume
xflot focus reset
xflot focus stop
xflot focus stats

# Media, System, Notifications & Hub
xflot media state | sessions | play | pause | next | prev | volume --percent <0-100> | mute
xflot system overview | cpu | gpu | ram | disk | network | battery | processes | uptime | hardware
xflot system set-volume --percent <0-100>
xflot system set-brightness --percent <0-100>
xflot notify --title "<title>" [--subtitle "<text>"] [--priority low|normal|high|urgent] [--duration-ms <ms>]
xflot appearance get | apply --preset <name> [--target island|taskbar|both] | restore [--mode undo|default]
xflot widgets list | show --id <id> | hide --id <id> | delete --id <id>
xflot hub state | open --tool <name> | close | search --query "<q>"
xflot agents list | register ... | update ... | complete ... | fail ... | unregister ...
xflot bridge status | audit | disconnect

# Raw AI Bridge tools
xflot tools list                       # List all 107 AI Bridge tools with schemas & permissions
xflot call <tool.name> [json_args]     # Call any AI Bridge tool directly
```

---

## 4. AI Agent & MCP Server Integration

Use `xflot` as an MCP server for external coding agents cleanly (`stdout` carries strictly JSON-RPC framing; diagnostics remain separated on `stderr` / pipe logs):

```powershell
# Inspect detected AI agent configs
xflot mcp clients

# Print verified configuration snippet for a client
xflot mcp config codex                  # antigravity | codex | opencode | claude-code | vscode

# Safely configure or disconnect an AI client (creates .bak backup, preserves existing servers)
xflot mcp config antigravity --configure --yes
xflot mcp config antigravity --disconnect

# Run live stdio MCP roundtrip check
xflot mcp config antigravity --test

# Start MCP stdio server (primary) or authenticated local HTTP transport
xflot mcp serve --client claude-code
xflot mcp serve --http 127.0.0.1:49152
```

For full MCP resource URIs (`xflot://state`, `xflot://notes`, `xflot://tasks`, etc.), RBAC permissions, and custom widget schemas, see [docs/AI_BRIDGE.md](docs/AI_BRIDGE.md).

---

## 5. Building & Packaging from Source

### Prerequisites
- Windows 10 (1903+) or Windows 11 (`x86_64`)
- Rust `1.80+` (`stable-x86_64-pc-windows-gnu` with MinGW-w64 `windres` in `PATH`, or `stable-x86_64-pc-windows-msvc`)

### Commands

```powershell
# Run full automated test suite (82 tests covering UI, Liquid Glass shaders, IPC, MCP, installer & rollback)
cargo test -- --test-threads=2

# Build release binaries + monotonic build bump + embedded installer package in dist/
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

Outputs in `dist\`:
- `dist\xflot-setup-x64.exe` — Single-file Windows installer, updater & uninstaller
- `dist\xflot-windows-x64-portable.zip` — Portable archive
- `dist\xflot-cli.exe` — Standalone CLI & MCP binary
- `dist\xflot-release.json` & `dist\SHA256SUMS.txt` — Release metadata & SHA-256 manifest

### Automated CI & Release Workflows (`.github/workflows/ci-and-release.yml`)
- **Pull Requests & `main` commits**: Runs the automated test suite on `windows-latest`, builds production binaries & `xflot-setup-x64.exe`, generates `xflot-release.json` + `SHA256SUMS.txt`, uploads build artifacts, and on pushes to `main` publishes/updates the `dev-latest` **prerelease** (never marking experimental commits as Stable releases).
- **Publishing a Stable Release**:
  ```powershell
  # Option A: Push a version tag
  git tag v0.2.2
  git push origin v0.2.2

  # Option B: Trigger manually from GitHub Actions -> workflow_dispatch (channel: stable)
  ```
  Both run tests, verify checksums, and publish a Stable GitHub Release marked **Latest**.

---

## Documentation
- [AI Bridge & MCP Reference](docs/AI_BRIDGE.md)
- [Architecture & Design](docs/ARCHITECTURE.md)
- [Build & Packaging Guide](docs/BUILD.md)
- [Module Development Guide](docs/MODULES.md)
- [Performance Benchmark Report](docs/BENCHMARKS.md)
