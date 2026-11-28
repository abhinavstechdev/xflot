# xflot — Ultra-Lightweight Native Dynamic Island for Windows 10 & 11

**xflot** is a production-ready, single-binary Dynamic Island for Windows 10 and Windows 11, written in Rust directly on Win32, DXGI, Direct2D, DirectWrite, and DirectComposition.

## Highlights
- **Zero-WebView, Zero-Electron**: Native `IDCompositionVisual` + `IDXGISwapChain1` (`DXGI_ALPHA_MODE_PREMULTIPLIED`) with `WS_EX_NOREDIRECTIONBITMAP`.
- **Zero-Render Idle**: Stops rendering immediately when spring physics settle (`0%` GPU, `< 0.1%` CPU).
- **Liquid Physics & Water-Droplet Split Island**: Velocity-preserving, interruptible damped spring solver with cubic-Bézier metaball droplet merging and separation.
- **Native Windows Integrations**:
  - **Media (GSMTC)**: Spotify, Chrome/Edge/YouTube, Windows Media Player with WIC album art & playback controls.
  - **Event-Driven System Alerts**: CoreAudio volume/mute, Caps/Num Lock, AC/Battery power transitions.
  - **Productivity & Quick Controls**: Focus/Pomodoro, Countdown, Stopwatch, Volume/Mute controls, and Drag-and-Drop File Tray.
  - **Automatic Gaming Mode**: Fullscreen/D3D game detection (`SHQueryUserNotificationState` + foreground rect) hides the island and pauses background collectors.
- **Local-First Privacy**: No accounts, no telemetry, no background services, no elevated privileges.

## Documentation
- [Architecture & Design](docs/ARCHITECTURE.md)
- [Build & Packaging Guide](docs/BUILD.md)
- [Module Development Guide](docs/MODULES.md)
- [Performance Benchmark Report](docs/BENCHMARKS.md)
