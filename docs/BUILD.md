# Building & Packaging xflot

## Prerequisites

- **OS**: Windows 10 (1903+) or Windows 11 (x86_64)
- **Rust Toolchain**: `1.80+` (`stable-x86_64-pc-windows-gnu` with MinGW-w64 UCRT, or `stable-x86_64-pc-windows-msvc` with Visual Studio Build Tools)

## Build Commands

### Debug Build
```powershell
cargo build
```

### Optimized Production Release Build
`Cargo.toml` configures:
- `opt-level = "s"` (size & instruction-cache optimized)
- `lto = true` (thin/fat Link-Time Optimization across crates)
- `codegen-units = 1`
- `panic = "abort"`
- `strip = true` (strips debug symbols)

```powershell
cargo build --release
```
The executables are output to:
- `target\release\xflot.exe` (native Dynamic Island + Taskbar + Liquid Glass + Named Pipe AI Bridge server)
- `target\release\xflot-cli.exe` (console CLI + stdio / authenticated local HTTP MCP server; installed globally as `bin\xflot.exe`)
- `target\release\xflot-setup-x64.exe` (standalone Windows installer, updater, and uninstaller with embedded production payload)

## Packaging Release Artifacts & Global Installer
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```
Produces in `dist\`:
- `dist\xflot-setup-x64.exe` (standalone installer supporting Current User `%LOCALAPPDATA%\Programs\xflot` and All Users `%ProgramFiles%\xflot` scopes, `--quiet`, `--uninstall`, `--allow-downgrade`)
- `dist\xflot-windows-x64-portable.zip`
- `dist\xflot-cli.exe`

User data (`notes.toml`, `tasks.toml`, `config.toml`, custom widgets, presets, permissions) is stored separately in `%APPDATA%\xflot\` and preserved across updates and uninstalls unless `--remove-data` is specified.

## Running

- Global CLI (after install): `xflot`, `xflot doctor`, `xflot status`, `xflot start`, `xflot settings`
- Normal dev run: `.\target\release\xflot.exe`
- Portable mode: place an empty or customized `xflot.toml` next to `xflot.exe`; `xflot` will read/write configuration locally instead of `%APPDATA%\xflot\config.toml`.
- Benchmark suite: `.\target\release\xflot.exe --benchmark`
- Demo state preview: `.\target\release\xflot.exe --demo-state <dormant|compact|split|notification|expanded|settings>`
- AI Bridge / MCP CLI: `xflot mcp serve` or `.\target\release\xflot-cli.exe status` (see [AI_BRIDGE.md](AI_BRIDGE.md))
