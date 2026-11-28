# xflot — Module Development Guide

## Architecture Overview
xflot uses an **event-driven, zero-idle-render** architecture:
- Background integrations push typed `AppEvent` values into `EventBus`, which wakes the Win32 UI thread via `PostMessageW(hwnd, WM_XFLOT_EVENT, 0, 0)`.
- No module is allowed to spawn a high-frequency polling loop or its own render thread.
- Optional modules are only instantiated/sampled when enabled in `Config.modules` and not suppressed by Gaming Mode (`activity.gaming_hidden`).

## Adding a New Module

1. **Define an `AppEvent` variant** in `src/core/events.rs` for your module's state updates.
2. **Add a view model** in `src/activity/types.rs` and register its priority & split-island rules in `ActivityManager::resolve_layout` (`src/activity/manager.rs`).
3. **Implement the module** under `src/modules/<your_module>.rs`:
   - Prefer native Windows callbacks (`WinRT` events, `COM` notifications, `WinEventHook`) over timers.
   - If periodic sampling is unavoidable (e.g., network/CPU counters), hook into `TIMER_1S_ID` in `src/core/app.rs` and gate on `!self.activity.gaming_hidden && !self.cfg.ultra_low_resource`.
4. **Render the compact/expanded views** in `src/render/painter.rs`, pushing `HitRegion` entries for interactive buttons.
5. **Add a toggle** in `EnabledModules` (`src/core/config.rs`) and `SettingsWindow` (`src/ui/settings_window.rs`).
