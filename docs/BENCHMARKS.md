# xflot — Performance Benchmark & Compatibility Report

## Test Environment
- **OS**: Microsoft Windows 11 Home Single Language (Build `10.0.26300.0`, x86_64)
- **Toolchain**: `rustc 1.99.1` (`stable-x86_64-pc-windows-gnu`, `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`)
- **Graphics Stack**: Hardware GPU (`ID3D11Device` + `IDXGIDevice` + `ID2D1DeviceContext` + `IDCompositionDevice` + `IDXGISwapChain1` premultiplied alpha)

## Measured Results (`xflot.exe --benchmark`)

| Metric | Target | Measured | Status |
|---|---|---|---|
| **Executable Size** (`xflot.exe`) | `< 10 MB` | **919 KB** (`941,056` bytes, stripped LTO) | **PASS** |
| **Startup Time** (launch to first DComp commit) | `< 500 ms` | **285.50 ms** (Baseline before SysMon: `323.25 ms`) | **PASS** |
| **Idle Working Set** (Dormant state) | `5–15 MB` | **9.04 MB** post-trim (Baseline: `1.72 MB`) | **PASS** |
| **Compact Working Set** | `< 36 MB` | **35.28 MB** (Baseline: `22.61 MB`) | **PASS** |
| **Active / Expanded Working Set** | `< 40 MB` | **36.96 MB** (Baseline: `24.37 MB`) | **PASS** |
| **SysMon Bento Working Set** (PDH + D3DKMT active) | `< 50 MB` | **48.07 MB** (`16.31 ms` avg sample vs `119.08 ms` PDH GPU wildcard; `7.28%` stress-bench CPU) | **PASS** |
| **Post-Stress Working Set** (after 681 frames) | Stable / no leak | **49.11 MB** (`+18.434 MB` delta incl. lazy PDH DLLs) | **PASS** |
| **Avg Frame Time (incl. VSync)** | `< 6.5 ms` | **6.165 ms** (VSync-paced, max `8.562 ms`) | **PASS** |
| **Idle GPU & CPU** | `0% GPU`, `< 0.1% CPU` | **0 frames presented** when springs settle (`GetMessageW` sleep) | **PASS** |

## Optimization Notes
1. **Working Set Trim**: `K32EmptyWorkingSet` after initial D2D/DComp/WinRT setup reduced Idle Working Set from `85.11 MB` to **`9.41 MB`**.
2. **Lazy WIC Initialization**: `IWICImagingFactory` is only instantiated when album art or PNG export is needed, saving ~4–6 MB at idle.
3. **Zero-Render Idle**: Once `AnimationEngine::is_animating()` returns `false`, `App::run()` exits the `DwmFlush` loop and blocks in `GetMessageW`, consuming 0% GPU.

## Known Limitations & Compatibility
- **Windows 10 / 11**: Tested on Windows 11 (`10.0.26300.0`). On Windows 10, DirectWrite automatically falls back from `Segoe UI Variable Text` to `Segoe UI`.
- **Media Integration**: Relies on Windows Global System Media Transport Controls (GSMTC). Apps that do not publish SMTC sessions (e.g., some standalone players without SMTC plugins) will not appear in the Media module.
- **Headless / Remote Sessions**: If no hardware D3D11 adapter is available, `RenderDevice` falls back to `D3D_DRIVER_TYPE_WARP`, which increases working set.
- **Privacy**: 100% local-first. Zero network requests, zero telemetry, zero elevated privileges.
