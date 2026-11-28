# xflot — Architecture & Engineering Design

## 1. Native Windows Rendering Technology Evaluation

| Technology | Idle RAM | Startup | Per-Pixel Alpha | Hardware Acceleration | High-Hz (120–165 Hz) | Verdict |
|---|---|---|---|---|---|---|
| **Win32 + DXGI + Direct2D + DirectComposition** | **6–12 MB** | **<150 ms** | Native (`DXGI_ALPHA_MODE_PREMULTIPLIED`) | Full GPU (`ID3D11Device` / `ID2D1Device`) | Native `DwmFlush` / `IDXGISwapChain1::Present(1, 0)` | **Selected** |
| Win32 + GDI+ / `UpdateLayeredWindow` | 5–10 MB | <100 ms | CPU-composited (`AC_SRC_ALPHA`) | None (CPU raster + DWM upload every frame) | High CPU at 144/165 Hz | Rejected (CPU bottleneck on liquid morphing) |
| WinUI 3 / Windows App SDK | 45–90 MB | 400–900 ms | Via XAML Island / DesktopAcrylic | DirectComposition | Good | Rejected (heavy runtime, large dependency) |
| WebView2 / Electron / Tauri | 90–250 MB | 800–2000 ms | Via Chromium compositor | GPU | Varies | Rejected (violates memory/startup/size targets) |

### Why Direct2D + DirectComposition + `WS_EX_NOREDIRECTIONBITMAP`
1. **Zero Redirection Bitmap**: Using `WS_EX_NOREDIRECTIONBITMAP` eliminates the GDI/DWM backing surface allocation for the HWND, saving VRAM and avoiding CPU-to-GPU bitmap copies.
2. **Premultiplied Alpha SwapChain**: `CreateSwapChainForComposition` with `DXGI_ALPHA_MODE_PREMULTIPLIED` and `DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL` renders directly into a DirectComposition visual (`IDCompositionVisual::SetContent`).
3. **Zero-Render Idle**: When animations settle (`Spring::is_settled()`), the render loop stops calling `Present` and sleeps in `MsgWaitForMultipleObjectsEx` / `GetMessageW`, yielding **0% GPU** and **<0.1% CPU**.
4. **Vector-First Liquid Geometry**: Direct2D `ID2D1PathGeometry` + cubic Bézier metaball bridges + `ID2D1Factory1` rounded/superellipse capsules scale crisply at any DPI (100%–300%) with zero raster sprite sheets.

---

## 2. Internal Component Architecture

```
src/
├── main.rs                  # Entry point, single-instance mutex, DPI init, event loop
├── core/
│   ├── app.rs               # Central orchestrator, state transitions, frame scheduler
│   ├── config.rs            # TOML configuration, presets, atomic persistence
│   ├── events.rs            # Typed internal event bus (no busy loops)
│   └── profiler.rs          # Low-overhead self-telemetry (working set, frame times, CPU)
├── window/
│   ├── island_window.rs     # Win32 HWND (TOPMOST, TOOLWINDOW, NOACTIVATE, click-through)
│   ├── monitor.rs           # Multi-monitor enumeration, mixed-DPI, work-area & placement
│   └── tray.rs              # System tray icon, context menu, Explorer restart recovery
├── render/
│   ├── device.rs            # D3D11 + DXGI + D2D1 + DWrite + DComp + WIC lifecycle & device-lost recovery
│   ├── geometry.rs          # Continuous-curvature capsule & liquid metaball droplet bridge math
│   ├── theme.rs             # Liquid Glass, Spatial Glass, Pure Black, Minimal, Gaming, Ultra-Lightweight tokens
│   └── painter.rs           # Draws Dormant, Compact, Expanded, Notification, Split states + vector icons
├── animation/
│   ├── spring.rs            # Damped harmonic oscillator (stiffness, damping, velocity preservation)
│   └── engine.rs            # Multi-channel spring coordinator, reduced-motion, settle detection
├── activity/
│   ├── manager.rs           # Priority queue, lifetimes, split-island pairing, preemption rules
│   └── types.rs             # Activity trait / descriptors, compact & expanded view models
├── modules/
│   ├── registry.rs          # Lazy activation/deactivation of optional modules
│   ├── media.rs             # Windows GSMTC (Spotify, Chrome/Edge/YouTube, WMP) + bounded WIC art cache
│   ├── sysmon.rs            # On-demand CPU, RAM, Network I/O, Battery (zero polling when inactive)
│   ├── sys_events.rs        # Event-driven Volume/Mute, Caps/NumLock, Power/Battery, USB/Device
│   ├── productivity.rs      # Pomodoro, Countdown, Stopwatch, Quick Notes, Local Clipboard History
│   ├── quick_controls.rs    # Volume, Media, Brightness, Power actions, App shortcuts
│   └── file_tray.rs         # Lightweight drag-and-drop file shelf
├── integration/
│   ├── gaming.rs            # Fullscreen / game detection (SHQueryUserNotificationState + WinEventHook)
│   └── startup.rs           # HKCU\Software\Microsoft\Windows\CurrentVersion\Run toggle
└── ui/
    └── settings_window.rs   # Native D2D/DComp settings window (destroys GPU resources on close)
```

---

## 3. Dynamic Island State Machine

```
                  ┌──────────────────────────────────────┐
                  │               HIDDEN                 │
                  │  (Fullscreen game/app or user hide)  │
                  └──────────────▲───────────┬───────────┘
                                 │           │ Game exits / show
       Fullscreen detected       │           ▼
                  ┌──────────────┴───────────────────────┐
                  │              DORMANT                 │
                  │   Tiny unobtrusive top-center pill   │
                  └───┬──────────┬──────────┬────────┬───┘
                      │          │          │        │
      Activity active │   Click/ │  2+ live │  Event │
      (Media/Timer)   │   Hover  │  compat. │  alert │
                      ▼          │          ▼        ▼
               ┌───────────┐     │   ┌───────────┐  ┌──────────────┐
               │  COMPACT  │◄────┼──►│   SPLIT   │  │ NOTIFICATION │
               │Single pill│     │   │Main+Drop  │  │ Temp expand  │
               └─────┬─────┘     │   └─────┬─────┘  └──────┬───────┘
                     │           │         │               │
             Expand  │           ▼         │ Expand        │ Timeout
                     └────►┌───────────┐◄──┘               │
                           │ EXPANDED  │◄──────────────────┘ (if clicked)
                           │Interactive│
                           └───────────┘
```

### Transition & Preemption Rules
1. **Priority Ordering**: `CriticalNotification (100)` > `SystemAlert (80)` > `Media / ActiveCall (50)` > `Timer / Pomodoro (40)` > `Productivity / FileTray (30)` > `SystemMonitor (20)` > `Dormant (0)`.
2. **Split Island Pairing**: When two compatible live activities are active (e.g., Media + Timer, or Media + SystemMonitor), the secondary activity emerges as a water-droplet capsule to the right of the main capsule, connected during separation by a cubic Bézier metaball neck that snaps cleanly once separated.
3. **Notification Preemption**: Transient notifications (volume change, Caps/Num Lock, USB, battery warning) expand smoothly for a configurable duration (`notification_duration_ms`, default 2200 ms) and then merge back into the previous state without losing state.
4. **Hit-Testing & Focus**: The overlay HWND uses `WS_EX_NOACTIVATE`. Areas outside the active capsule(s) return `HTTRANSPARENT` or are clipped by the DComp visual / `SetWindowRgn` / `WM_NCHITTEST`, ensuring 100% mouse pass-through to underlying apps.

---

## 4. Visual Design System

- **Surfaces**:
  - *Pure Black*: `#08080A` (96%–100% opacity), `#FFFFFF14` 1px inner specular rim.
  - *Liquid Glass*: `#0E1015` (84% opacity) + subtle top-edge specular gradient (`#FFFFFF28` → `#FFFFFF06`), soft inner highlight.
  - *Spatial Glass*: `#12151C` (78% opacity) + dual-layer depth rim and context-aware accent glow.
- **Geometry**: Continuous-curvature pill (`radius = min(h/2, configured_radius)`), smooth organic interpolation during resize.
- **Typography**: `Segoe UI Variable` (Windows 11) with automatic fallback to `Segoe UI` (Windows 10) via DirectWrite, tabular figures (`tnum`) for timers and metrics so digits never jitter.
- **Accent Colors**: Context-aware (album-art dominant color extraction for Media, emerald for charging, amber for timer, crimson for low battery/mute, user-configurable default `#4F8CFF`).

---

## 5. Measurable Performance Budgets

| Metric | Target | Measurement Method |
|---|---|---|
| Idle Private Working Set | 5–15 MB | `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX::WorkingSetSize` / `PrivateUsage`) |
| Active / Expanded Memory | < 25 MB | Same, with Media + Timer + Art cache active |
| Idle CPU Usage | < 0.1% | `GetProcessTimes` delta over 10s idle window |
| Idle GPU Usage | ~0% (zero frames presented) | Render counter = 0 when settled |
| Startup Time | < 500 ms | `QueryPerformanceCounter` from `main()` to first DComp commit |
| Release Binary Size | < 10 MB | `target/release/xflot.exe` |
| Animation Frame Time | < 4.0 ms (supports 165 Hz = 6.06 ms budget) | `QPC` around `paint()` + `Present()` |
