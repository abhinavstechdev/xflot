//! Real-time optical Liquid Glass rendering engine (D3D11 + HLSL + DXGI Desktop Duplication).
//!
//! Renders physically inspired curved-lens refraction, dual-pass frosted diffusion blur,
//! optional subtle chromatic dispersion, Fresnel edge reflections, top specular highlights,
//! adaptive background luminance contrast, and outer ambient shadows beneath crisp D2D UI.

use crate::core::config::{
    BackgroundStyle, GeometryStyle, GlassAppearanceProfile, GlassMaterialPreset, GlassQualityMode,
};
use crate::render::device::RenderDevice;
use crate::render::geometry::CapsuleRect;
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows::core::{Interface, Result, PCSTR};
use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Bitmap1, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_HARDWARE,
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_RESOURCE_MISC_FLAG, D3D11_RESOURCE_MISC_SHARED, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource, IDXGISurface, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SetWindowDisplayAffinity, SM_CXSCREEN, SM_CYSCREEN, WINDOW_DISPLAY_AFFINITY,
};

const WDA_NONE_FLAG: WINDOW_DISPLAY_AFFINITY = WINDOW_DISPLAY_AFFINITY(0x0000_0000);
const WDA_EXCLUDEFROMCAPTURE_FLAG: WINDOW_DISPLAY_AFFINITY = WINDOW_DISPLAY_AFFINITY(0x0000_0011);

/// Coordinates a single active DXGI Desktop Duplication session across the entire process
/// and pauses duplication cleanly while external capture tools / overlays operate.
static BACKDROP_DUPL_LEASE: AtomicUsize = AtomicUsize::new(0);
static NEXT_SAMPLER_ID: AtomicUsize = AtomicUsize::new(1);
static EXTERNAL_CAPTURE_PAUSED: AtomicBool = AtomicBool::new(false);
static DUPL_UNSUPPORTED_LATCH: AtomicBool = AtomicBool::new(false);

pub fn set_external_capture_paused(paused: bool) {
    EXTERNAL_CAPTURE_PAUSED.store(paused, Ordering::SeqCst);
}

pub fn is_external_capture_paused() -> bool {
    EXTERNAL_CAPTURE_PAUSED.load(Ordering::SeqCst)
}

/// Runtime diagnostic component isolation flags for controlled troubleshooting (`--diag-screenshots`).
/// All flags default to enabled (`false` = normal production behavior).
#[derive(Debug, Clone, Copy, Default)]
pub struct DiagDisableFlags {
    pub liquid_glass_backdrop: bool,
    pub dxgi_duplication: bool,
    pub custom_taskbar: bool,
    pub global_hotkeys: bool,
    pub always_on_top: bool,
    pub screenshot_module: bool,
    pub edge_peek: bool,
    pub capture_exclusion_flags: bool,
    pub transparent_overlay: bool,
}

/// Resolved rendering tier after Auto adaptation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedQualityTier {
    Eco,
    Balanced,
    Ultra,
}

impl ResolvedQualityTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Balanced",
            Self::Ultra => "Ultra",
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::Eco => 0,
            Self::Balanced => 1,
            Self::Ultra => 2,
        }
    }
}

/// Runtime telemetry snapshot passed into adaptive quality resolution.
#[derive(Debug, Clone, Copy, Default)]
pub struct QualitySignals {
    pub on_battery: bool,
    pub battery_pct: Option<u8>,
    pub cpu_pct: f32,
    pub gpu_pct: f32,
    pub fullscreen_game: bool,
    pub is_visible: bool,
}

/// Resolves `GlassQualityMode` into concrete shader/sampling tier.
pub fn resolve_quality_tier(mode: GlassQualityMode, sig: QualitySignals) -> ResolvedQualityTier {
    match mode {
        GlassQualityMode::Eco => ResolvedQualityTier::Eco,
        GlassQualityMode::Balanced => ResolvedQualityTier::Balanced,
        GlassQualityMode::Ultra => ResolvedQualityTier::Ultra,
        GlassQualityMode::Auto => {
            if !sig.is_visible {
                return ResolvedQualityTier::Eco;
            }
            if sig.fullscreen_game
                || (sig.on_battery && sig.battery_pct.map_or(false, |p| p <= 25))
                || sig.cpu_pct >= 82.0
            {
                ResolvedQualityTier::Eco
            } else if sig.on_battery || sig.cpu_pct >= 55.0 || sig.gpu_pct >= 72.0 {
                ResolvedQualityTier::Balanced
            } else {
                ResolvedQualityTier::Ultra
            }
        }
    }
}

/// Configures whether an application window is excluded from Windows screen capture
/// (`WDA_EXCLUDEFROMCAPTURE`) or included normally (`WDA_NONE`, never `WDA_MONITOR`).
pub fn set_window_capture_visibility(hwnd: HWND, exclude: bool) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let flag = if exclude {
        WDA_EXCLUDEFROMCAPTURE_FLAG
    } else {
        WDA_NONE_FLAG
    };
    unsafe { SetWindowDisplayAffinity(hwnd, flag).is_ok() }
}

/// Excludes an application overlay window from screen capture / DXGI duplication.
pub fn exclude_window_from_capture(hwnd: HWND) -> bool {
    set_window_capture_visibility(hwnd, true)
}

/// Edge-attachment classification for optical glass SDF geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassEdgeMode {
    Floating = 0,
    TopNotch = 1,
    BottomNotch = 2,
}

/// Input parameters for drawing one optical Liquid Glass region onto a render target.
#[derive(Debug, Clone)]
pub struct GlassDrawRequest {
    pub main_rect: CapsuleRect,
    pub drop_rect: Option<CapsuleRect>,
    pub edge_mode: GlassEdgeMode,
    pub meniscus: f32,
    pub alpha_mul: f32,
    pub accent_rgb: [u8; 3],
    pub hover_sheen_x: f32,
    pub screen_origin_px: (i32, i32),
    pub canvas_px: (u32, u32),
    pub scale: f32,
    pub profile: GlassAppearanceProfile,
    pub tier: ResolvedQualityTier,
    pub ambient_tint_alpha: f32,
    pub self_occlude: bool,
    pub debug_raw_backdrop: bool,
}

/// Live optical diagnostics reported to Settings / Developer Diagnostics (never fakes optical active on fallback).
#[derive(Debug, Clone, Default)]
pub struct GlassDiagnostics {
    pub render_mode: String,
    pub active_backend: String,
    pub active_shader: String,
    pub active_material: String,
    pub backdrop_valid: bool,
    pub backdrop_source: String,
    pub capture_status: String,
    pub refraction_status: String,
    pub capture_resolution: (u32, u32),
    pub backdrop_crop_size: (u32, u32),
    pub last_capture_ms_ago: Option<u64>,
    pub capture_fps: f32,
    pub shader_status: String,
    pub effective_params: String,
    pub adapter_name: String,
    pub composition_alpha_mode: String,
    pub texture_memory_kb: u32,
    pub avg_frame_ms: f32,
    pub fallback_active: bool,
    pub fallback_reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackdropTestPattern {
    ColorfulWallpaper,
    Checkerboard,
    StudioCalibration,
    SplitBlackWhite,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurCB {
    inv_tex_size: [f32; 2],
    dir: [f32; 2],
    radius: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassCB {
    canvas_size: [f32; 2],
    backdrop_size: [f32; 2],
    main_rect: [f32; 4],   // x, y, w, h in physical px
    drop_rect: [f32; 4],   // x, y, w, h in physical px (z<=0 if none)
    shape_meta: [f32; 4],  // main_r, drop_r, edge_mode, meniscus
    optical_a: [f32; 4],   // refraction_intensity, transparency, tint_strength, edge_thickness
    optical_b: [f32; 4],   // reflection_intensity (Fresnel), chromatic_dispersion, shadow_intensity, alpha_mul
    tint_flags: [f32; 4],  // tint_r, tint_g, tint_b, adaptive_contrast (0/1)
    accent_anim: [f32; 4], // accent_r, accent_g, accent_b, hover_sheen_x
    sampling: [f32; 4],    // origin_x, origin_y, blur_mix, backdrop_mode (0=none,1=direct,2=self_occlude)
    extra: [f32; 4],       // tier, ambient_tint_alpha, corner_curvature, scale
    extra2: [f32; 4],      // specular_intensity, is_pure_black_hint, reserved, reserved
}

const HLSL_VS_FULLSCREEN: &str = r#"
struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut main(uint vid : SV_VertexID) {
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}
"#;

const HLSL_PS_BLUR: &str = r#"
Texture2D srcTex : register(t0);
SamplerState linSamp : register(s0);

cbuffer BlurCB : register(b0) {
    float2 invTexSize;
    float2 dir;
    float radius;
    float3 _pad;
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 main(PSIn input) : SV_Target {
    static const float offsets[5] = { 0.0, 1.3846154, 3.2307692, 5.0769231, 6.9230769 };
    static const float weights[5] = { 0.2041636, 0.3040055, 0.0750496, 0.0170147, 0.0018484 };

    float stepScale = max(0.35, radius / 7.0);
    float4 acc = srcTex.SampleLevel(linSamp, input.uv, 0) * weights[0];
    [unroll]
    for (int i = 1; i < 5; ++i) {
        float2 d = dir * invTexSize * (offsets[i] * stepScale);
        acc += srcTex.SampleLevel(linSamp, clamp(input.uv + d, 0.001, 0.999), 0) * weights[i];
        acc += srcTex.SampleLevel(linSamp, clamp(input.uv - d, 0.001, 0.999), 0) * weights[i];
    }
    return acc;
}
"#;

const HLSL_PS_LIQUID_GLASS: &str = r#"
Texture2D sharpTex : register(t0);
Texture2D blurTex  : register(t1);
SamplerState linSamp : register(s0);

cbuffer GlassCB : register(b0) {
    float2 canvasSize;
    float2 backdropSize;
    float4 mainRect;    // x, y, w, h
    float4 dropRect;    // x, y, w, h
    float4 shapeMeta;   // main_r, drop_r, edge_mode (0=float,1=top,2=bot), meniscus
    float4 opticalA;    // refraction, transparency, tint_strength, edge_thickness
    float4 opticalB;    // fresnel_reflection, dispersion, shadow_intensity, alpha_mul
    float4 tintFlags;   // tint_r, tint_g, tint_b, adaptive_contrast
    float4 accentAnim;  // accent_r, accent_g, accent_b, hover_sheen_x
    float4 sampling;    // origin_x, origin_y, blur_mix, has_backdrop (0=none, 1=direct, 2=self_occlude)
    float4 extra;       // tier, ambient_tint_alpha, corner_curvature, scale
    float4 extra2;      // specular_intensity, is_pure_black, 0, 0
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float sdRoundedBox(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

float smin(float a, float b, float k) {
    if (k <= 0.001) return min(a, b);
    float h = saturate(0.5 + 0.5 * (b - a) / k);
    return lerp(b, a, h) - k * h * (1.0 - h);
}

float sdGlassShape(float2 pos) {
    float2 mc = mainRect.xy + mainRect.zw * 0.5;
    float2 mb = mainRect.zw * 0.5;
    float mr = clamp(shapeMeta.x, 1.0, min(mb.x, mb.y));
    float edgeMode = shapeMeta.z;
    float scale = max(1.0, extra.w);

    float dMain = sdRoundedBox(pos - mc, mb, mr);

    if (edgeMode > 0.5 && edgeMode < 1.5) {
        float shoulder = clamp(10.0 * scale, 5.0, min(18.0 * scale, mainRect.z * 0.25));
        float2 topCenter = float2(mc.x, (mainRect.y + mainRect.w) * 0.5 - 6.0 * scale);
        float2 topHalf = float2(mb.x, (mainRect.y + mainRect.w) * 0.5 + 6.0 * scale);
        float dBar = sdRoundedBox(pos - topCenter, topHalf, mr);
        dMain = min(dMain, dBar);

        if (pos.y <= shoulder * 1.15) {
            float x0 = mainRect.x;
            float x1 = mainRect.x + mainRect.z;
            if (pos.x >= x0 - shoulder && pos.x <= x0 + 1.0) {
                float2 cL = float2(x0 - shoulder, shoulder);
                float dEarL = max(pos.y - shoulder, shoulder - length(pos - cL));
                dMain = min(dMain, dEarL);
            } else if (pos.x >= x1 - 1.0 && pos.x <= x1 + shoulder) {
                float2 cR = float2(x1 + shoulder, shoulder);
                float dEarR = max(pos.y - shoulder, shoulder - length(pos - cR));
                dMain = min(dMain, dEarR);
            }
        }
    } else if (edgeMode >= 1.5) {
        float shoulder = clamp(10.0 * scale, 5.0, min(18.0 * scale, mainRect.z * 0.25));
        float yBottom = canvasSize.y;
        float topY = mainRect.y;
        float extH = max(4.0, yBottom - topY) + 8.0 * scale;
        float2 botCenter = float2(mc.x, topY + extH * 0.5);
        float2 botHalf = float2(mb.x, extH * 0.5);
        float dBar = sdRoundedBox(pos - botCenter, botHalf, mr);
        dMain = min(dMain, dBar);

        if (pos.y >= yBottom - shoulder * 1.15) {
            float x0 = mainRect.x;
            float x1 = mainRect.x + mainRect.z;
            if (pos.x >= x0 - shoulder && pos.x <= x0 + 1.0) {
                float2 cL = float2(x0 - shoulder, yBottom - shoulder);
                float dEarL = max((yBottom - pos.y) - shoulder, shoulder - length(pos - cL));
                dMain = min(dMain, dEarL);
            } else if (pos.x >= x1 - 1.0 && pos.x <= x1 + shoulder) {
                float2 cR = float2(x1 + shoulder, yBottom - shoulder);
                float dEarR = max((yBottom - pos.y) - shoulder, shoulder - length(pos - cR));
                dMain = min(dMain, dEarR);
            }
        }
    }

    if (dropRect.z > 4.0 && dropRect.w > 4.0) {
        float2 dc = dropRect.xy + dropRect.zw * 0.5;
        float2 db = dropRect.zw * 0.5;
        float dr = clamp(shapeMeta.y, 1.0, min(db.x, db.y));
        float dDrop = sdRoundedBox(pos - dc, db, dr);
        float gap = max(0.0, dropRect.x - (mainRect.x + mainRect.z));
        float bridgeK = clamp(18.0 * scale - gap * 0.35, 2.0, 14.0 * scale);
        dMain = smin(dMain, dDrop, bridgeK);
    }

    return dMain;
}

float3 sampleRawUV(float2 uv, float blurMix) {
    uv = clamp(uv, 0.002, 0.998);
    float3 sharpCol = sharpTex.SampleLevel(linSamp, uv, 0).rgb;
    float3 blurCol  = blurTex.SampleLevel(linSamp, uv, 0).rgb;
    return lerp(sharpCol, blurCol, blurMix);
}

// Samples background at `screenPx`:
// - In direct mode (`sampling.w` ~ 1.0): reads unoccluded desktop/pattern directly.
// - In WDA_NONE self-occlude mode (`sampling.w` > 1.5): smoothly blends from the unoccluded
//   outer perimeter around the island so edge lens refraction & adaptive contrast never cause
//   feedback loops, while leaving center clarity to real DWM window transparency.
float3 sampleBackdrop(float2 screenPx, float blurMix) {
    float2 bSize = max(backdropSize, float2(1.0, 1.0));
    if (sampling.w <= 1.5) {
        return sampleRawUV((screenPx - sampling.xy) / bSize, blurMix);
    }

    float pad = 4.0 * max(1.0, extra.w);
    float xL = max(2.0, mainRect.x - pad);
    float xR = min(canvasSize.x - 2.0, mainRect.x + mainRect.z + pad);
    float yT = max(2.0, mainRect.y - pad);
    float yB = min(canvasSize.y - 2.0, mainRect.y + mainRect.w + pad);

    if (screenPx.x > xL && screenPx.x < xR && screenPx.y > yT && screenPx.y < yB) {
        // Keep edge pixels sharp (no forced 0.35 blur) so curved rim refraction bends lines cleanly
        float tx = saturate((screenPx.x - xL) / max(xR - xL, 1.0));
        float ty = saturate((screenPx.y - yT) / max(yB - yT, 1.0));
        float3 cL = sampleRawUV((float2(xL, screenPx.y) - sampling.xy) / bSize, blurMix);
        float3 cR = sampleRawUV((float2(xR, screenPx.y) - sampling.xy) / bSize, blurMix);
        float3 cB = sampleRawUV((float2(screenPx.x, yB) - sampling.xy) / bSize, blurMix);
        float3 hBlend = lerp(cL, cR, tx);
        if (mainRect.y > pad + 2.0) {
            float3 cT = sampleRawUV((float2(screenPx.x, yT) - sampling.xy) / bSize, blurMix);
            float3 vBlend = lerp(cT, cB, ty);
            float wH = sin(ty * 3.14159265);
            return lerp(vBlend, hBlend, 0.5 * (1.0 - wH * 0.35));
        }
        return lerp(hBlend, cB, ty * 0.65);
    }

    return sampleRawUV((screenPx - sampling.xy) / bSize, blurMix);
}

float4 main(PSIn input) : SV_Target {
    float2 pos = input.uv * canvasSize;
    float scale = max(1.0, extra.w);
    float d = sdGlassShape(pos);

    float alphaMul = saturate(opticalB.w);
    if (alphaMul <= 0.005) {
        return float4(0, 0, 0, 0);
    }

    float inside = smoothstep(0.85, -0.85, d);

    // Subtle soft ambient drop shadow outside boundary
    float shadowIntensity = saturate(opticalB.z);
    float shadowSpread = 10.0 * scale;
    float shadowAlpha = 0.0;
    if (d > -1.0 && shadowIntensity > 0.001) {
        float yBias = max(0.0, d - 1.0 * scale);
        shadowAlpha = exp(-(yBias * yBias) / max(8.0, shadowSpread * shadowSpread * 0.36))
                    * 0.22 * shadowIntensity * (1.0 - inside) * alphaMul;
    }

    if (inside <= 0.001) {
        return float4(0.0, 0.0, 0.0, shadowAlpha);
    }

    float hasBackdrop = sampling.w;

    // Debug visualization mode: display exact raw acquired backdrop texture before refraction
    if (extra2.z > 0.5) {
        float edgeMaskDbg = smoothstep(1.8 * scale, 0.0, max(0.0, -d));
        if (hasBackdrop > 0.5) {
            float2 bSize = max(backdropSize, float2(1.0, 1.0));
            float3 rawBg = sampleRawUV((pos - sampling.xy) / bSize, 0.0);
            float3 col = lerp(rawBg, float3(0.0, 0.95, 1.0), edgeMaskDbg * 0.85);
            return float4(col * inside, inside);
        } else {
            float stripe = ((int(pos.x + pos.y) / 10) % 2 == 0) ? 0.55 : 0.16;
            float3 errCol = lerp(float3(stripe, 0.06, 0.10), float3(1.0, 0.25, 0.6), edgeMaskDbg);
            return float4(errCol * inside, inside * 0.92);
        }
    }

    // Analytic SDF gradient pointing outward at glass perimeter
    float eps = 1.2;
    float dx = sdGlassShape(pos + float2(eps, 0.0)) - sdGlassShape(pos - float2(eps, 0.0));
    float dy = sdGlassShape(pos + float2(0.0, eps)) - sdGlassShape(pos - float2(0.0, eps));
    float2 grad = float2(dx, dy);
    float gLen = length(grad);
    float2 n2 = (gLen > 1e-4) ? (grad / gLen) : float2(0.0, -1.0);

    // Curved optical lens bezel profile: crisp flat/clear center + smooth curved refracting boundary
    float edgeDepth = max(0.0, -d);
    float rimWidth = clamp(lerp(13.0, 24.0, saturate(opticalA.w / 3.5)) * scale, 11.0, min(mainRect.z, mainRect.w) * 0.44);
    float rimT = saturate(edgeDepth / rimWidth); // 0 at boundary, 1 in clear flat center
    float bevelSlope = pow(1.0 - smoothstep(0.0, 1.0, rimT), 1.85);

    float refraction = clamp(opticalA.x, 0.0, 1.0);
    float2 mCenter = mainRect.xy + mainRect.zw * 0.5;
    float2 radialDir = pos - mCenter;
    float radialLen = length(radialDir);
    float2 radialN = (radialLen > 1e-3) ? (radialDir / radialLen) : n2;

    float dispPx = bevelSlope * 18.0 * refraction * scale;
    // Unified curved lens displacement (combines SDF normal + subtle radial edge lens compression)
    float2 refractVec = lerp(n2, radialN, 0.28) * dispPx;
    float2 refractedPos = pos - refractVec;

    float trans = saturate(opticalA.y);
    float tintStr = saturate(opticalA.z);
    float blurRaw = saturate(sampling.z);
    float blurMix = blurRaw * lerp(1.0, 0.35, trans);
    float tier = extra.x;

    float3 tintRgb = tintFlags.rgb;
    float3 refractedBg = tintRgb;
    float3 baseBg = tintRgb;

    if (hasBackdrop > 0.5 && tier > 0.5) {
        float dispNorm = saturate(opticalB.y);
        float chromPx = dispNorm * 4.2 * bevelSlope * scale;
        if (chromPx > 0.12 && tier > 1.5) {
            float3 colR = sampleBackdrop(pos - refractVec - n2 * chromPx, blurMix * 0.90);
            float3 colG = sampleBackdrop(refractedPos, blurMix);
            float3 colB = sampleBackdrop(pos - max(0.0, dispPx - chromPx) * normalize(refractVec + 1e-4), blurMix * 0.90);
            refractedBg = float3(colR.r, colG.g, colB.b);
        } else {
            refractedBg = sampleBackdrop(refractedPos, blurMix);
        }
        baseBg = sampleBackdrop(pos, blurMix);
    }

    float bgLum = dot(baseBg, float3(0.2126, 0.7152, 0.0722));
    // Adaptive contrast: gentle cool micro-absorption over very bright backgrounds so foreground text stays readable
    float adaptiveVeilAlpha = 0.0;
    float3 adaptiveTint = tintRgb;
    if (tintFlags.w > 0.5 && hasBackdrop > 0.5 && bgLum > 0.55) {
        float bright = saturate((bgLum - 0.55) / 0.45);
        adaptiveVeilAlpha = bright * 0.22 * (1.0 - trans * 0.25);
        adaptiveTint = lerp(tintRgb, float3(0.05, 0.07, 0.12), 0.78);
    }

    float effectiveTint = saturate(tintStr * (1.0 - trans * 0.74) + adaptiveVeilAlpha);
    float3 tintLayerRgb = lerp(tintRgb, adaptiveTint, saturate(adaptiveVeilAlpha * 4.0));

    float normY = saturate((pos.y - mainRect.y) / max(mainRect.w, 1.0));
    float ambW = saturate(extra.y) * (1.0 - normY * 0.75) * 0.08;

    float nz = sqrt(max(0.06, 1.0 - bevelSlope * 0.88));
    float3 N = normalize(float3(n2.x * sqrt(1.0 - nz * nz), n2.y * sqrt(1.0 - nz * nz), nz));
    float3 V = float3(0.0, 0.0, 1.0);
    float fresnelRaw = pow(saturate(1.0 - dot(N, V)), 3.2);
    float rimMask = smoothstep(clamp(opticalA.w, 0.5, 3.5) * 1.35 * scale, 0.0, edgeDepth);
    float fresnelMask = saturate(fresnelRaw * (0.35 + 0.65 * bevelSlope) + rimMask * 0.42);

    float sheenX = (accentAnim.w - 0.5) * 0.45;
    float3 Ltop = normalize(float3(sheenX, -0.82, 0.57));
    float3 Htop = normalize(Ltop + V);
    float specBand = smoothstep(rimWidth * 0.55, 0.0, edgeDepth);
    float specTop = pow(saturate(dot(N, Htop)), 44.0) * specBand;
    float specBot = pow(saturate(dot(N, normalize(float3(-sheenX * 0.4, 0.88, 0.47)))), 52.0) * rimMask * 0.35;

    float reflStr = saturate(opticalB.x);
    float specStr = saturate(extra2.x);
    float3 fresnelCol = lerp(float3(0.84, 0.92, 1.0), float3(1.0, 1.0, 1.0), smoothstep(0.4, -0.9, n2.y));
    float3 edgeLight = fresnelCol * (fresnelMask * 0.34 * reflStr)
                     + float3(1.0, 0.995, 0.99) * ((specTop + specBot) * 0.48 * specStr);

    float3 outRgb;
    float glassAlpha;

    if (hasBackdrop > 0.5 && hasBackdrop <= 1.5 && tier > 0.5) {
        // Direct unoccluded backdrop (HideIsland WDA_EXCLUDEFROMCAPTURE, GDI unoccluded or Glass Studio Preview):
        float3 bodyCol = lerp(refractedBg, tintLayerRgb, effectiveTint);
        bodyCol = lerp(bodyCol, accentAnim.rgb, ambW);
        outRgb = saturate(bodyCol + edgeLight);
        glassAlpha = clamp(lerp(0.96, 0.99, effectiveTint) * alphaMul, 0.0, 1.0);
    } else if (hasBackdrop > 1.5 && tier > 0.5) {
        // Live Desktop IncludeIsland (WDA_NONE):
        // Center transmits real DWM desktop cleanly at true transparency,
        // while curved bezel rim renders crisp unblurred refracted perimeter lines matching Studio.
        float rimZone = smoothstep(0.01, 0.28, bevelSlope);
        float fillBodyAlpha = saturate(effectiveTint + blurMix * (1.0 - trans) * 0.20 + ambW);
        float edgeRefrAlpha = rimZone * saturate(refraction * 0.95 + fresnelMask * 0.45 * reflStr + specTop * 0.50 * specStr);
        glassAlpha = clamp(max(fillBodyAlpha, edgeRefrAlpha), 0.03, 0.98) * alphaMul;

        float3 centerCol = lerp(tintLayerRgb, accentAnim.rgb, ambW);
        float3 rimRefrCol = lerp(refractedBg, tintLayerRgb, effectiveTint * 0.70);
        outRgb = saturate(lerp(centerCol, rimRefrCol, rimZone) + edgeLight);
    } else {
        // Static Translucency fallback / Eco (no backdrop acquired):
        float fillA = clamp(lerp(0.90, 0.12, trans) + effectiveTint * 0.35, 0.08, 0.94);
        glassAlpha = clamp(max(fillA, rimMask * 0.24 * reflStr), 0.08, 0.95) * alphaMul;
        outRgb = saturate(lerp(tintLayerRgb, accentAnim.rgb, ambW) + edgeLight * 0.7);
    }

    float outA = max(shadowAlpha, inside * glassAlpha);
    float3 outPremul = outRgb * (inside * glassAlpha);
    return float4(outPremul, outA);
}
"#;

struct SharedDuplState {
    monitor_index: usize,
    dupl_dev: ID3D11Device,
    dupl_ctx: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    shared_tex: ID3D11Texture2D,
    shared_handle: HANDLE,
    staging_tex: Option<ID3D11Texture2D>,
    output_rect: RECT,
    output_w: u32,
    output_h: u32,
    adapter_name: String,
    frame_seq: u64,
    last_acquire: Instant,
    fps_ema: f32,
    has_frame: bool,
    last_error: String,
}

thread_local! {
    static SHARED_DUPL: RefCell<Option<SharedDuplState>> = const { RefCell::new(None) };
    static ACTIVE_SAMPLERS: RefCell<u64> = const { RefCell::new(0) };
    static LAST_DUPL_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
    static DUPL_COOLDOWN: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

fn drop_shared_dupl() {
    SHARED_DUPL.with(|cell| {
        *cell.borrow_mut() = None;
    });
    let _ = BACKDROP_DUPL_LEASE.store(0, Ordering::SeqCst);
}

fn wide_name(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

unsafe fn collect_outputs_across_adapters(
    monitor_index: usize,
    origin_hint: (i32, i32),
) -> (
    Vec<(windows::Win32::Graphics::Dxgi::IDXGIAdapter1, IDXGIOutput1, RECT, String)>,
    Vec<String>,
) {
    let mut list: Vec<(bool, bool, windows::Win32::Graphics::Dxgi::IDXGIAdapter1, IDXGIOutput1, RECT, String)> = Vec::new();
    let mut summary: Vec<String> = Vec::new();
    let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
        return (Vec::new(), summary);
    };
    let px = origin_hint.0 + 16;
    let py = origin_hint.1 + 16;
    let mut ai = 0u32;

    while let Ok(adapter) = factory.EnumAdapters1(ai) {
        ai += 1;
        let Ok(adesc) = adapter.GetDesc1() else { continue };
        if (adesc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let adapter_name = wide_name(&adesc.Description);
        let lname = adapter_name.to_ascii_lowercase();
        let is_igpu = adesc.VendorId == 0x8086
            || (adesc.VendorId == 0x1002 && adesc.DedicatedVideoMemory <= (4 * 1024 * 1024 * 1024usize))
            || lname.contains("radeon(tm) graphics")
            || lname.contains("740m")
            || lname.contains("780m")
            || lname.contains("iris")
            || lname.contains("uhd");

        let mut oi = 0u32;
        let mut out_count = 0u32;
        while let Ok(output) = adapter.EnumOutputs(oi) {
            oi += 1;
            out_count += 1;
            let Ok(odesc) = output.GetDesc() else { continue };
            let r = odesc.DesktopCoordinates;
            if let Ok(o1) = output.cast::<IDXGIOutput1>() {
                let contains = px >= r.left && px < r.right && py >= r.top && py < r.bottom;
                let idx_match = (oi as usize).saturating_sub(1) == monitor_index;
                list.push((contains || idx_match, is_igpu, adapter.clone(), o1, r, adapter_name.clone()));
            }
        }
        summary.push(format!("{}(outputs={})", adapter_name, out_count));
    }
    // Sort: matching monitor first, iGPU preferred over dGPU
    list.sort_by_key(|(matched, is_igpu, _, _, _, _)| (!*matched, !*is_igpu));
    let out = list.into_iter().map(|(_, _, a, o, r, n)| (a, o, r, n)).collect();
    (out, summary)
}

/// Bounded DXGI Desktop Duplication backdrop sampler for zero-readback GPU sampling.
pub struct BackdropSampler {
    sampler_id: usize,
    monitor_index: usize,
    output_w: u32,
    output_h: u32,
    desktop_origin_x: i32,
    desktop_origin_y: i32,
    backdrop_tex: Option<ID3D11Texture2D>,
    backdrop_srv: Option<ID3D11ShaderResourceView>,
    opened_shared_handle: isize,
    opened_shared_tex: Option<ID3D11Texture2D>,
    backdrop_w: u32,
    backdrop_h: u32,
    last_copied_seq: u64,
    has_valid_frame: bool,
    last_acquire: Instant,
    synthetic_mode: bool,
    active_pattern: BackdropTestPattern,
    pub split_center_u: f32,
    split_center_cached: f32,
    pub synthetic_fallback: bool,
    pub capture_fps: f32,
    pub active_adapter_name: String,
    pub capture_source: &'static str,
    pub last_capture_at: Option<Instant>,
    pub last_error: String,
    gdi_mem_dc: HDC,
    gdi_bmp: HBITMAP,
    gdi_bits: *mut u8,
    gdi_w: u32,
    gdi_h: u32,
}

impl BackdropSampler {
    pub fn new(monitor_index: usize) -> Self {
        Self {
            sampler_id: NEXT_SAMPLER_ID.fetch_add(1, Ordering::Relaxed),
            monitor_index,
            output_w: 0,
            output_h: 0,
            desktop_origin_x: 0,
            desktop_origin_y: 0,
            backdrop_tex: None,
            backdrop_srv: None,
            opened_shared_handle: 0,
            opened_shared_tex: None,
            backdrop_w: 0,
            backdrop_h: 0,
            last_copied_seq: 0,
            has_valid_frame: false,
            last_acquire: Instant::now() - Duration::from_secs(10),
            synthetic_mode: false,
            active_pattern: BackdropTestPattern::ColorfulWallpaper,
            split_center_u: 0.5,
            split_center_cached: 0.5,
            synthetic_fallback: false,
            capture_fps: 0.0,
            active_adapter_name: String::new(),
            capture_source: "None",
            last_capture_at: None,
            last_error: String::from("Initialized"),
            gdi_mem_dc: HDC::default(),
            gdi_bmp: HBITMAP::default(),
            gdi_bits: std::ptr::null_mut(),
            gdi_w: 0,
            gdi_h: 0,
        }
    }

    fn sampler_bit(&self) -> u64 {
        1u64 << ((self.sampler_id % 63) as u32)
    }

    /// Release desktop duplication resources cleanly when paused/hidden/Eco.
    pub fn release_duplication(&mut self) {
        let bit = self.sampler_bit();
        let remaining = ACTIVE_SAMPLERS.with(|c| {
            let mut m = c.borrow_mut();
            *m &= !bit;
            *m
        });
        if remaining == 0 {
            drop_shared_dupl();
        }
    }

    /// Force release of all GPU textures (e.g., on device lost or when Disabled).
    pub fn reset(&mut self) {
        self.release_duplication();
        self.opened_shared_tex = None;
        self.opened_shared_handle = 0;
        self.backdrop_tex = None;
        self.backdrop_srv = None;
        self.backdrop_w = 0;
        self.backdrop_h = 0;
        self.has_valid_frame = false;
    }

    pub fn backdrop_size(&self) -> (u32, u32) {
        (self.backdrop_w, self.backdrop_h)
    }

    pub fn output_resolution(&self) -> (u32, u32) {
        if self.output_w > 0 && self.output_h > 0 {
            (self.output_w, self.output_h)
        } else {
            (self.backdrop_w, self.backdrop_h)
        }
    }

    pub fn has_backdrop(&self) -> bool {
        self.has_valid_frame && self.backdrop_srv.is_some()
    }

    pub fn is_live_dxgi(&self) -> bool {
        self.has_backdrop() && !self.synthetic_mode && !self.synthetic_fallback
    }

    pub fn srv(&self) -> Option<&ID3D11ShaderResourceView> {
        self.backdrop_srv.as_ref()
    }

    pub fn texture_memory_kb(&self) -> u32 {
        let b = if self.backdrop_tex.is_some() {
            self.backdrop_w * self.backdrop_h * 4
        } else {
            0
        };
        let s = SHARED_DUPL.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|sd| sd.output_w * sd.output_h * 4)
                .unwrap_or(0)
        });
        (b + s) / 1024
    }

    pub fn ensure_synthetic_backdrop(
        &mut self,
        dev: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> Result<()> {
        self.ensure_pattern_backdrop(dev, BackdropTestPattern::ColorfulWallpaper, w, h)
    }

    pub fn set_test_pattern(&mut self, pattern: BackdropTestPattern) {
        if self.active_pattern != pattern {
            self.active_pattern = pattern;
            self.has_valid_frame = false;
        }
    }

    /// Populate a crisp optical test pattern on GPU (Studio preview, headless exports, acceptance tests).
    pub fn ensure_pattern_backdrop(
        &mut self,
        dev: &ID3D11Device,
        pattern: BackdropTestPattern,
        w: u32,
        h: u32,
    ) -> Result<()> {
        let w = w.max(64);
        let h = h.max(64);
        if self.synthetic_mode
            && self.active_pattern == pattern
            && (self.split_center_cached - self.split_center_u).abs() < 0.002
            && self.backdrop_w == w
            && self.backdrop_h == h
            && self.has_valid_frame
        {
            return Ok(());
        }

        let split_u = self.split_center_u.clamp(0.05, 0.95);
        self.split_center_cached = split_u;
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let fy = y as f32 / h as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let (r, g, b): (f32, f32, f32) = match pattern {
                    BackdropTestPattern::Checkerboard => {
                        let cell = ((x / 18) + (y / 18)) % 2 == 0;
                        let line = (x % 36 == 0) || (y % 36 == 0);
                        if line {
                            (255.0, 120.0, 48.0)
                        } else if cell {
                            (242.0, 246.0, 252.0)
                        } else {
                            (22.0, 26.0, 36.0)
                        }
                    }
                    BackdropTestPattern::SplitBlackWhite => {
                        let grid = (x % 24 == 0) || (y % 24 == 0);
                        if fx < split_u {
                            if grid { (64.0, 128.0, 255.0) } else { (12.0, 14.0, 18.0) }
                        } else if grid {
                            (24.0, 96.0, 210.0)
                        } else {
                            (246.0, 248.0, 252.0)
                        }
                    }
                    BackdropTestPattern::StudioCalibration => {
                        // Combined gradient wave + crisp checkerboard + bold calibration lines for Studio preview
                        let checker = if ((x / 16) + (y / 16)) % 2 == 0 { 1.0 } else { 0.56 };
                        let hline = (y % 20 == 0) || (y % 20 == 1);
                        let vline = x % 32 == 0;
                        let base_r = (36.0 + 170.0 * fx + 35.0 * (fx * 8.0 + fy * 4.0).sin()) * checker;
                        let base_g = (72.0 + 130.0 * (1.0 - fy) + 28.0 * (fy * 9.0).cos()) * checker;
                        let base_b = (158.0 + 92.0 * fy + 30.0 * (fx * 6.0).sin()) * checker;
                        if hline {
                            (255.0, 232.0, 120.0)
                        } else if vline {
                            (130.0, 230.0, 255.0)
                        } else {
                            (base_r, base_g, base_b)
                        }
                    }
                    BackdropTestPattern::ColorfulWallpaper => {
                        let wave = (fx * 9.0 + fy * 4.5).sin() * 0.5 + 0.5;
                        let line = (x % 32 == 0) || (y % 32 == 0);
                        let band = if line {
                            1.18
                        } else if ((x / 24) + (y / 24)) % 2 == 0 {
                            1.0
                        } else {
                            0.84
                        };
                        let accent_orb = {
                            let dx = fx - 0.52;
                            let dy = fy - 0.44;
                            (-(dx * dx * 8.0 + dy * dy * 10.0)).exp()
                        };
                        let r = (38.0 + 138.0 * fx + 62.0 * accent_orb + 26.0 * wave) * band;
                        let g = (76.0 + 96.0 * (1.0 - fy) + 84.0 * accent_orb) * band;
                        let b = (146.0 + 94.0 * fy + 48.0 * wave) * band;
                        (r, g, b)
                    }
                };
                let idx = ((y * w + x) * 4) as usize;
                data[idx] = b.clamp(0.0, 255.0) as u8;
                data[idx + 1] = g.clamp(0.0, 255.0) as u8;
                data[idx + 2] = r.clamp(0.0, 255.0) as u8;
                data[idx + 3] = 255;
            }
        }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr() as *const c_void,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        unsafe {
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex_opt))?;
            let tex = tex_opt.expect("CreateTexture2D returned None");
            let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
            dev.CreateShaderResourceView(&tex, None, Some(&mut srv_opt))?;
            self.backdrop_tex = Some(tex);
            self.backdrop_srv = srv_opt;
            self.backdrop_w = w;
            self.backdrop_h = h;
            self.has_valid_frame = true;
            self.synthetic_mode = true;
            self.active_pattern = pattern;
            self.last_error = String::from("Synthetic test pattern active");
        }
        Ok(())
    }

    fn ensure_cropped_texture(&mut self, dev: &ID3D11Device, w: u32, h: u32) -> Result<()> {
        let w = w.max(64);
        let h = h.max(64);
        if !self.synthetic_mode && self.backdrop_tex.is_some() && self.backdrop_w == w && self.backdrop_h == h {
            return Ok(());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_FLAG(0).0 as u32,
        };
        unsafe {
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&desc, None, Some(&mut tex_opt))?;
            let tex = tex_opt.expect("CreateTexture2D cropped returned None");
            let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
            dev.CreateShaderResourceView(&tex, None, Some(&mut srv_opt))?;
            self.backdrop_tex = Some(tex);
            self.backdrop_srv = srv_opt;
            self.backdrop_w = w;
            self.backdrop_h = h;
            self.synthetic_mode = false;
        }
        Ok(())
    }

    fn ensure_shared_dupl(&mut self, origin_px: (i32, i32)) -> bool {
        if EXTERNAL_CAPTURE_PAUSED.load(Ordering::SeqCst) {
            self.last_error = String::from("Paused for external screenshot capture");
            return false;
        }
        let now = Instant::now();
        let cooling = DUPL_COOLDOWN.with(|c| c.borrow().map(|until| now < until).unwrap_or(false));
        if cooling {
            self.last_error = LAST_DUPL_ERROR.with(|e| e.borrow().clone());
            return false;
        }

        ACTIVE_SAMPLERS.with(|c| *c.borrow_mut() |= self.sampler_bit());

        let has_matching = SHARED_DUPL.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|sd| sd.monitor_index == self.monitor_index)
                .unwrap_or(false)
        });
        if has_matching {
            return true;
        }

        // Rebuild shared DXGI duplication trying all matching adapters/outputs (iGPU first)
        drop_shared_dupl();
        unsafe {
            let (candidates, adapter_summary) = collect_outputs_across_adapters(self.monitor_index, origin_px);
            if candidates.is_empty() {
                let msg = format!("No DXGI outputs across adapters [{}]", adapter_summary.join(", "));
                LAST_DUPL_ERROR.with(|e| *e.borrow_mut() = msg.clone());
                DUPL_COOLDOWN.with(|c| *c.borrow_mut() = Some(now + Duration::from_secs(5)));
                self.last_error = msg;
                return false;
            }

            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut chosen: Option<(ID3D11Device, ID3D11DeviceContext, IDXGIOutputDuplication, RECT, String)> = None;
            let mut errs: Vec<String> = Vec::new();

            for (adapter1, output1, r, adapter_name) in candidates {
                let Ok(adapter_base) = adapter1.cast::<IDXGIAdapter>() else { continue };
                let mut dupl_dev_opt: Option<ID3D11Device> = None;
                if D3D11CreateDevice(
                    &adapter_base,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dupl_dev_opt),
                    None,
                    None,
                )
                .is_err()
                {
                    let _ = D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        None,
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut dupl_dev_opt),
                        None,
                        None,
                    );
                }
                let Some(dupl_dev) = dupl_dev_opt else {
                    errs.push(format!("{}: D3D11CreateDevice failed", adapter_name));
                    continue;
                };
                let Ok(dupl_ctx) = dupl_dev.GetImmediateContext() else { continue };

                // Try IDXGIOutput5::DuplicateOutput1 first (supports WCG / 10-bit / HDR / Optimus scanout conversion)
                let dupl_try = if let Ok(output5) = output1.cast::<IDXGIOutput5>() {
                    let fmts = [DXGI_FORMAT_B8G8R8A8_UNORM];
                    match output5.DuplicateOutput1(&dupl_dev, 0, &fmts) {
                        Ok(d) => Ok(d),
                        Err(_) => output1.DuplicateOutput(&dupl_dev),
                    }
                } else {
                    output1.DuplicateOutput(&dupl_dev)
                };

                match dupl_try {
                    Ok(dupl) => {
                        chosen = Some((dupl_dev, dupl_ctx, dupl, r, adapter_name));
                        break;
                    }
                    Err(e) => {
                        errs.push(format!("{}: DuplicateOutput {:?}", adapter_name, e.code()));
                    }
                }
            }

            let Some((dupl_dev, dupl_ctx, dupl, r, adapter_name)) = chosen else {
                let msg = format!("{} [{}]", errs.join("; "), adapter_summary.join(", "));
                LAST_DUPL_ERROR.with(|e| *e.borrow_mut() = msg.clone());
                DUPL_COOLDOWN.with(|c| *c.borrow_mut() = Some(now + Duration::from_secs(6)));
                self.last_error = msg;
                return false;
            };

            let out_w = (r.right - r.left).max(64) as u32;
            let out_h = (r.bottom - r.top).max(64) as u32;
            let shared_desc = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut shared_tex_opt: Option<ID3D11Texture2D> = None;
            if dupl_dev
                .CreateTexture2D(&shared_desc, None, Some(&mut shared_tex_opt))
                .is_err()
            {
                self.last_error = String::from("CreateTexture2D shared failed");
                return false;
            }
            let Some(shared_tex) = shared_tex_opt else { return false };
            let Ok(shared_res) = shared_tex.cast::<IDXGIResource>() else { return false };
            let Ok(shared_handle) = shared_res.GetSharedHandle() else { return false };

            BACKDROP_DUPL_LEASE.store(self.sampler_id, Ordering::SeqCst);
            LAST_DUPL_ERROR.with(|e| e.borrow_mut().clear());
            self.active_adapter_name = adapter_name.clone();
            self.last_error = String::from("None");

            SHARED_DUPL.with(|cell| {
                *cell.borrow_mut() = Some(SharedDuplState {
                    monitor_index: self.monitor_index,
                    dupl_dev,
                    dupl_ctx,
                    duplication: dupl,
                    shared_tex,
                    shared_handle,
                    staging_tex: None,
                    output_rect: r,
                    output_w: out_w,
                    output_h: out_h,
                    adapter_name,
                    frame_seq: 0,
                    last_acquire: Instant::now() - Duration::from_secs(10),
                    fps_ema: 0.0,
                    has_frame: false,
                    last_error: String::from("None"),
                });
            });
            true
        }
    }

    fn release_gdi_cache(&mut self) {
        unsafe {
            if !self.gdi_bmp.is_invalid() {
                let _ = DeleteObject(self.gdi_bmp);
                self.gdi_bmp = HBITMAP::default();
            }
            if !self.gdi_mem_dc.is_invalid() {
                let _ = DeleteDC(self.gdi_mem_dc);
                self.gdi_mem_dc = HDC::default();
            }
            self.gdi_bits = std::ptr::null_mut();
            self.gdi_w = 0;
            self.gdi_h = 0;
        }
    }

    /// Bounded live GDI region capture (`BitBlt` of only `backdrop_w x backdrop_h`) used strictly
    /// when DXGI Desktop Duplication fails on hybrid Optimus/MUX systems (`0x887A0004`).
    fn try_capture_gdi_region(
        &mut self,
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        origin_px: (i32, i32),
        size_px: (u32, u32),
        now: Instant,
    ) -> bool {
        let w = size_px.0.max(64);
        let h = size_px.1.max(64);
        unsafe {
            let screen_dc = GetDC(HWND::default());
            if screen_dc.is_invalid() {
                return false;
            }
            if self.gdi_mem_dc.is_invalid() || self.gdi_bmp.is_invalid() || self.gdi_w != w || self.gdi_h != h {
                self.release_gdi_cache();
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.is_invalid() {
                    let _ = ReleaseDC(HWND::default(), screen_dc);
                    return false;
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w as i32,
                        biHeight: -(h as i32), // top-down BGRA
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0 as u32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                if let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    if !hbmp.is_invalid() && !bits.is_null() {
                        SelectObject(mem_dc, hbmp);
                        self.gdi_mem_dc = mem_dc;
                        self.gdi_bmp = hbmp;
                        self.gdi_bits = bits as *mut u8;
                        self.gdi_w = w;
                        self.gdi_h = h;
                    } else {
                        let _ = DeleteDC(mem_dc);
                    }
                } else {
                    let _ = DeleteDC(mem_dc);
                }
            }
            if self.gdi_bits.is_null() {
                let _ = ReleaseDC(HWND::default(), screen_dc);
                return false;
            }
            let ok = BitBlt(
                self.gdi_mem_dc,
                0,
                0,
                w as i32,
                h as i32,
                screen_dc,
                origin_px.0,
                origin_px.1,
                SRCCOPY,
            )
            .is_ok();
            let _ = ReleaseDC(HWND::default(), screen_dc);
            if !ok {
                return false;
            }
            if self.ensure_cropped_texture(dev, w, h).is_err() {
                return false;
            }
            if let Some(ref dst_tex) = self.backdrop_tex {
                let dst_box = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: w,
                    bottom: h,
                    back: 1,
                };
                ctx.UpdateSubresource(
                    dst_tex,
                    0,
                    Some(&dst_box),
                    self.gdi_bits as *const c_void,
                    w * 4,
                    0,
                );
                let prev = self.last_acquire;
                let dt = now.duration_since(prev).as_secs_f32();
                if dt > 0.002 && dt < 2.0 {
                    let inst = (1.0 / dt).min(120.0);
                    self.capture_fps = if self.capture_fps <= 0.1 { inst } else { self.capture_fps * 0.8 + inst * 0.2 };
                }
                self.last_acquire = now;
                self.last_capture_at = Some(now);
                self.output_w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
                self.output_h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
                self.capture_source = "Live GDI Region (DXGI Fallback)";
                self.has_valid_frame = true;
                return true;
            }
        }
        false
    }

    /// Acquires desktop backdrop frame (non-blocking 0ms wait) and GPU-copies only the
    /// cropped window region `(origin_px, size_px)` into the cached backdrop texture.
    pub fn sample_region(
        &mut self,
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        origin_px: (i32, i32),
        size_px: (u32, u32),
        min_interval_ms: u64,
    ) -> bool {
        if self.synthetic_fallback {
            let _ = self.ensure_pattern_backdrop(dev, self.active_pattern, size_px.0, size_px.1);
            self.capture_source = "Synthetic Test Pattern";
            self.last_capture_at = Some(Instant::now());
            return self.has_valid_frame;
        }
        if EXTERNAL_CAPTURE_PAUSED.load(Ordering::SeqCst) {
            self.release_duplication();
            self.last_error = String::from("Paused for external screenshot capture");
            return self.has_valid_frame;
        }

        let now = Instant::now();
        if !self.ensure_shared_dupl(origin_px) {
            // Try bounded GDI fallback throttled to min_interval_ms when DXGI returns 0x887A0004
            if now.duration_since(self.last_acquire).as_millis() >= min_interval_ms as u128 {
                if !self.try_capture_gdi_region(dev, ctx, origin_px, size_px, now) {
                    self.last_acquire = now;
                }
            }
            return self.has_valid_frame;
        }

        let mut drop_dupl_err: Option<String> = None;
        let mut shared_handle_to_open: HANDLE = HANDLE(std::ptr::null_mut());
        let mut latest_seq: u64 = 0;

        SHARED_DUPL.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(sd) = guard.as_mut() else { return };
            self.desktop_origin_x = sd.output_rect.left;
            self.desktop_origin_y = sd.output_rect.top;
            self.output_w = sd.output_w;
            self.output_h = sd.output_h;
            self.active_adapter_name = sd.adapter_name.clone();

            if now.duration_since(sd.last_acquire).as_millis() >= min_interval_ms as u128 {
                let prev_t = sd.last_acquire;
                sd.last_acquire = now;
                unsafe {
                    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut res: Option<IDXGIResource> = None;
                    match sd.duplication.AcquireNextFrame(0, &mut info, &mut res) {
                        Ok(()) => {
                            if let Some(desktop_res) = res {
                                if let Ok(src_tex) = desktop_res.cast::<ID3D11Texture2D>() {
                                    sd.dupl_ctx.CopyResource(&sd.shared_tex, &src_tex);
                                    sd.dupl_ctx.Flush();
                                    sd.frame_seq = sd.frame_seq.wrapping_add(1).max(1);
                                    sd.has_frame = true;
                                    sd.last_error = String::from("None");
                                    let dt = now.duration_since(prev_t).as_secs_f32();
                                    if dt > 0.002 && dt < 2.0 {
                                        let inst_fps = (1.0 / dt).min(240.0);
                                        sd.fps_ema = if sd.fps_ema <= 0.1 {
                                            inst_fps
                                        } else {
                                            sd.fps_ema * 0.8 + inst_fps * 0.2
                                        };
                                    }
                                }
                            }
                            let _ = sd.duplication.ReleaseFrame();
                        }
                        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                            // Desktop visually unchanged: shared_tex still holds valid desktop
                        }
                        Err(e)
                            if e.code() == DXGI_ERROR_ACCESS_LOST
                                || e.code() == DXGI_ERROR_ACCESS_DENIED
                                || e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE =>
                        {
                            drop_dupl_err = Some(format!("DXGI duplication access interrupted ({:?})", e.code()));
                        }
                        Err(e) => {
                            drop_dupl_err = Some(format!("DXGI duplication error ({:?})", e.code()));
                        }
                    }
                }
            }
            shared_handle_to_open = sd.shared_handle;
            latest_seq = sd.frame_seq;
            self.capture_fps = sd.fps_ema;
        });

        if let Some(err_msg) = drop_dupl_err {
            LAST_DUPL_ERROR.with(|e| *e.borrow_mut() = err_msg.clone());
            DUPL_COOLDOWN.with(|c| *c.borrow_mut() = Some(Instant::now() + Duration::from_secs(2)));
            self.last_error = err_msg;
            drop_shared_dupl();
            return self.has_valid_frame;
        }

        if latest_seq == 0 {
            return self.has_valid_frame;
        }

        if self.has_valid_frame
            && self.last_copied_seq == latest_seq
            && now.duration_since(self.last_acquire).as_millis() < min_interval_ms as u128
        {
            return true;
        }

        if self.ensure_cropped_texture(dev, size_px.0, size_px.1).is_err() {
            self.last_error = String::from("ensure_cropped_texture failed");
            return false;
        }

        self.last_acquire = now;
        unsafe {
            let h_raw = shared_handle_to_open.0 as isize;
            if h_raw != 0 && self.opened_shared_handle != h_raw {
                let mut opened: Option<ID3D11Texture2D> = None;
                let _ = dev.OpenSharedResource(shared_handle_to_open, &mut opened);
                self.opened_shared_tex = opened;
                self.opened_shared_handle = h_raw;
            }

            let rel_x = origin_px.0 - self.desktop_origin_x;
            let rel_y = origin_px.1 - self.desktop_origin_y;
            let dst_w = self.backdrop_w as i32;
            let dst_h = self.backdrop_h as i32;
            let src_l = rel_x.clamp(0, self.output_w as i32);
            let src_t = rel_y.clamp(0, self.output_h as i32);
            let src_r = (rel_x + dst_w).clamp(0, self.output_w as i32);
            let src_b = (rel_y + dst_h).clamp(0, self.output_h as i32);

            if src_r > src_l && src_b > src_t {
                if let (Some(ref dst_tex), Some(ref src_shared)) =
                    (&self.backdrop_tex, &self.opened_shared_tex)
                {
                    let dst_x = (src_l - rel_x).max(0) as u32;
                    let dst_y = (src_t - rel_y).max(0) as u32;
                    let box_region = D3D11_BOX {
                        left: src_l as u32,
                        top: src_t as u32,
                        front: 0,
                        right: src_r as u32,
                        bottom: src_b as u32,
                        back: 1,
                    };
                    ctx.CopySubresourceRegion(
                        dst_tex,
                        0,
                        dst_x,
                        dst_y,
                        0,
                        src_shared,
                        0,
                        Some(&box_region),
                    );
                    self.last_copied_seq = latest_seq;
                    self.has_valid_frame = true;
                    self.capture_source = "Live DXGI Duplication";
                    self.last_capture_at = Some(now);
                    self.last_error = String::from("None");
                } else if let Some(ref dst_tex) = self.backdrop_tex {
                    // Cross-adapter fallback: copy bounded crop only via small staging texture
                    let copy_w = (src_r - src_l) as u32;
                    let copy_h = (src_b - src_t) as u32;
                    SHARED_DUPL.with(|cell| {
                        let mut guard = cell.borrow_mut();
                        if let Some(sd) = guard.as_mut() {
                            let need_staging = sd
                                .staging_tex
                                .as_ref()
                                .map(|st| {
                                    let mut d = D3D11_TEXTURE2D_DESC::default();
                                    st.GetDesc(&mut d);
                                    d.Width < copy_w || d.Height < copy_h
                                })
                                .unwrap_or(true);
                            if need_staging {
                                let st_desc = D3D11_TEXTURE2D_DESC {
                                    Width: dst_w as u32,
                                    Height: dst_h as u32,
                                    MipLevels: 1,
                                    ArraySize: 1,
                                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                    Usage: D3D11_USAGE_STAGING,
                                    BindFlags: 0,
                                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                                    MiscFlags: 0,
                                };
                                let mut st_opt = None;
                                if sd.dupl_dev.CreateTexture2D(&st_desc, None, Some(&mut st_opt)).is_ok() {
                                    sd.staging_tex = st_opt;
                                }
                            }
                            if let Some(ref st) = sd.staging_tex {
                                let src_box = D3D11_BOX {
                                    left: src_l as u32,
                                    top: src_t as u32,
                                    front: 0,
                                    right: src_r as u32,
                                    bottom: src_b as u32,
                                    back: 1,
                                };
                                sd.dupl_ctx.CopySubresourceRegion(st, 0, 0, 0, 0, &sd.shared_tex, 0, Some(&src_box));
                                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                                if sd.dupl_ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok() {
                                    let dst_x = (src_l - rel_x).max(0) as u32;
                                    let dst_y = (src_t - rel_y).max(0) as u32;
                                    let dst_box = D3D11_BOX {
                                        left: dst_x,
                                        top: dst_y,
                                        front: 0,
                                        right: dst_x + copy_w,
                                        bottom: dst_y + copy_h,
                                        back: 1,
                                    };
                                    ctx.UpdateSubresource(
                                        dst_tex,
                                        0,
                                        Some(&dst_box),
                                        mapped.pData,
                                        mapped.RowPitch,
                                        0,
                                    );
                                    sd.dupl_ctx.Unmap(st, 0);
                                    self.last_copied_seq = latest_seq;
                                    self.has_valid_frame = true;
                                    self.capture_source = "Live DXGI Duplication (Cross-Adapter)";
                                    self.last_capture_at = Some(now);
                                    self.last_error = String::from("None");
                                }
                            }
                        }
                    });
                }
            }
        }
        self.has_valid_frame
    }

    /// Releases the active OS `IDXGIOutputDuplication` lease once idle past `max_idle_ms`
    /// while retaining the last sampled GPU backdrop texture so external capture tools never contend.
    pub fn release_if_idle(&mut self, max_idle_ms: u64) {
        if self.last_acquire.elapsed().as_millis() >= max_idle_ms as u128 {
            self.release_duplication();
        }
    }
}

impl Drop for BackdropSampler {
    fn drop(&mut self) {
        self.release_duplication();
        self.release_gdi_cache();
    }
}

struct GlassOutSlot {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
    dpi_i: i32,
}

/// Reusable optical Liquid Glass D3D11 + HLSL rendering engine shared by Dynamic Island and Taskbar.
pub struct LiquidGlassEngine {
    vs_fullscreen: ID3D11VertexShader,
    ps_blur: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    sampler_linear: ID3D11SamplerState,
    blend_premul: ID3D11BlendState,
    cb_blur: ID3D11Buffer,
    cb_glass: ID3D11Buffer,
    blur_tex_a: Option<ID3D11Texture2D>,
    blur_rtv_a: Option<ID3D11RenderTargetView>,
    blur_srv_a: Option<ID3D11ShaderResourceView>,
    blur_tex_b: Option<ID3D11Texture2D>,
    blur_rtv_b: Option<ID3D11RenderTargetView>,
    blur_srv_b: Option<ID3D11ShaderResourceView>,
    blur_w: u32,
    blur_h: u32,
    out_slots: [Option<GlassOutSlot>; 2],
    pub sampler: BackdropSampler,
    pub avg_frame_ms: f32,
    pub last_tier: ResolvedQualityTier,
    pub last_effective_params: String,
    pub last_shader_ok: bool,
}

fn compile_hlsl(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut blob: Option<ID3DBlob> = None;
    let mut err: Option<ID3DBlob> = None;
    unsafe {
        let hr = D3DCompile(
            source.as_ptr() as *const c_void,
            source.len(),
            None,
            None,
            None,
            entry,
            target,
            1 << 11, // D3DCOMPILE_OPTIMIZATION_LEVEL3 -> (1 << 15) is L3, (1 << 11) enable strictness
            0,
            &mut blob,
            Some(&mut err),
        );
        if let Err(e) = hr {
            if let Some(err_blob) = err {
                let ptr = err_blob.GetBufferPointer() as *const u8;
                let len = err_blob.GetBufferSize();
                let msg = std::str::from_utf8(std::slice::from_raw_parts(ptr, len))
                    .unwrap_or("HLSL compile error");
                eprintln!("HLSL compile error: {}", msg);
            }
            return Err(e);
        }
        Ok(blob.expect("D3DCompile succeeded with None blob"))
    }
}

impl LiquidGlassEngine {
    pub fn new(d3d_device: &ID3D11Device, monitor_index: usize) -> Result<Self> {
        let vs_blob = compile_hlsl(
            HLSL_VS_FULLSCREEN,
            PCSTR(b"main\0".as_ptr()),
            PCSTR(b"vs_5_0\0".as_ptr()),
        )?;
        let ps_blur_blob = compile_hlsl(
            HLSL_PS_BLUR,
            PCSTR(b"main\0".as_ptr()),
            PCSTR(b"ps_5_0\0".as_ptr()),
        )?;
        let ps_glass_blob = compile_hlsl(
            HLSL_PS_LIQUID_GLASS,
            PCSTR(b"main\0".as_ptr()),
            PCSTR(b"ps_5_0\0".as_ptr()),
        )?;

        unsafe {
            let vs_bytes = std::slice::from_raw_parts(
                vs_blob.GetBufferPointer() as *const u8,
                vs_blob.GetBufferSize(),
            );
            let mut vs_fullscreen: Option<ID3D11VertexShader> = None;
            d3d_device.CreateVertexShader(vs_bytes, None, Some(&mut vs_fullscreen))?;

            let psb_bytes = std::slice::from_raw_parts(
                ps_blur_blob.GetBufferPointer() as *const u8,
                ps_blur_blob.GetBufferSize(),
            );
            let mut ps_blur: Option<ID3D11PixelShader> = None;
            d3d_device.CreatePixelShader(psb_bytes, None, Some(&mut ps_blur))?;

            let psg_bytes = std::slice::from_raw_parts(
                ps_glass_blob.GetBufferPointer() as *const u8,
                ps_glass_blob.GetBufferSize(),
            );
            let mut ps_glass: Option<ID3D11PixelShader> = None;
            d3d_device.CreatePixelShader(psg_bytes, None, Some(&mut ps_glass))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler_linear: Option<ID3D11SamplerState> = None;
            d3d_device.CreateSamplerState(&samp_desc, Some(&mut sampler_linear))?;

            let rt_blend = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = rt_blend;
            let mut blend_premul: Option<ID3D11BlendState> = None;
            d3d_device.CreateBlendState(&blend_desc, Some(&mut blend_premul))?;

            let cb_blur_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<BlurCB>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cb_blur: Option<ID3D11Buffer> = None;
            d3d_device.CreateBuffer(&cb_blur_desc, None, Some(&mut cb_blur))?;

            let cb_glass_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<GlassCB>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cb_glass: Option<ID3D11Buffer> = None;
            d3d_device.CreateBuffer(&cb_glass_desc, None, Some(&mut cb_glass))?;

            Ok(Self {
                vs_fullscreen: vs_fullscreen.expect("vs_fullscreen"),
                ps_blur: ps_blur.expect("ps_blur"),
                ps_glass: ps_glass.expect("ps_glass"),
                sampler_linear: sampler_linear.expect("sampler_linear"),
                blend_premul: blend_premul.expect("blend_premul"),
                cb_blur: cb_blur.expect("cb_blur"),
                cb_glass: cb_glass.expect("cb_glass"),
                blur_tex_a: None,
                blur_rtv_a: None,
                blur_srv_a: None,
                blur_tex_b: None,
                blur_rtv_b: None,
                blur_srv_b: None,
                blur_w: 0,
                blur_h: 0,
                out_slots: [None, None],
                sampler: BackdropSampler::new(monitor_index),
                avg_frame_ms: 0.0,
                last_tier: ResolvedQualityTier::Ultra,
                last_effective_params: String::from("Initialized"),
                last_shader_ok: true,
            })
        }
    }

    pub fn diagnostics(
        &self,
        adapter_name: &str,
        preset: GlassMaterialPreset,
        background_style: BackgroundStyle,
        glass_quality: GlassQualityMode,
        include_island_mode: bool,
    ) -> GlassDiagnostics {
        let mut mem_kb = self.sampler.texture_memory_kb();
        if self.blur_tex_a.is_some() {
            mem_kb += (self.blur_w * self.blur_h * 4 * 2) / 1024;
        }
        for s in self.out_slots.iter().flatten() {
            mem_kb += (s.w * s.h * 4) / 1024;
        }

        let is_pure_black = background_style == BackgroundStyle::PureBlack
            || preset == GlassMaterialPreset::PureBlack;
        let is_eco = glass_quality == GlassQualityMode::Eco
            || self.last_tier == ResolvedQualityTier::Eco;
        let is_paused = is_external_capture_paused();

        let backdrop_valid = self.sampler.has_backdrop();
        let last_capture_ms_ago = self
            .sampler
            .last_capture_at
            .map(|t| t.elapsed().as_millis() as u64);

        let (render_mode, capture_status, refraction_status, fallback_active, fallback_reason) =
            if is_pure_black {
                (
                    "Pure Black",
                    "Bypassed (Pure Black)",
                    "Bypassed (Pure Black Material)",
                    false,
                    String::from("Pure Black preset selected"),
                )
            } else if is_eco {
                (
                    "Static Translucency (Eco)",
                    "Bypassed (Eco Mode)",
                    "Fallback (Eco Reduced Power)",
                    true,
                    String::from("Adaptive Quality is Eco (capture bypassed)"),
                )
            } else if is_paused {
                (
                    if backdrop_valid { "Native Backdrop (Paused)" } else { "Static Translucency" },
                    "Paused (Screenshot Yield)",
                    if backdrop_valid { "Cached Backdrop Active" } else { "Fallback (Paused)" },
                    !backdrop_valid,
                    String::from("Paused while Windows Snipping/Screenshot overlay active"),
                )
            } else if self.sampler.synthetic_fallback {
                (
                    "Synthetic Optical Preview",
                    "Synthetic Pattern (Studio/Export)",
                    "Active (HLSL_PS_LIQUID_GLASS)",
                    false,
                    String::from("None (Preview calibration pattern)"),
                )
            } else if self.sampler.is_live_dxgi() {
                let mode_note = if include_island_mode {
                    "None (IncludeIsland: Center DWM + Perimeter Refraction)"
                } else {
                    "None (HideIsland: Full Direct Unoccluded Refraction)"
                };
                (
                    "Live Optical Refraction",
                    self.sampler.capture_source,
                    "Active (HLSL_PS_LIQUID_GLASS)",
                    false,
                    String::from(mode_note),
                )
            } else {
                (
                    "Static Translucency (Fallback)",
                    "Invalid / No Live Backdrop",
                    "Fallback Active (Static Tint Only)",
                    true,
                    if self.sampler.last_error.is_empty() {
                        String::from("No desktop frame captured yet")
                    } else {
                        self.sampler.last_error.clone()
                    },
                )
            };

        let active_backend = if is_pure_black {
            "D3D11 + Direct2D (Pure Black)"
        } else if fallback_active {
            "D3D11 + HLSL Static Fallback (No Live Backdrop)"
        } else {
            "D3D11 + HLSL Optical SDF + DComp"
        };

        let active_shader = if is_pure_black {
            "None (D2D Solid)"
        } else {
            "HLSL_PS_LIQUID_GLASS + HLSL_PS_BLUR (ps_5_0)"
        };

        let shader_status = if !self.last_shader_ok {
            "Shader Error".to_string()
        } else if is_pure_black {
            "Bypassed (Pure Black)".to_string()
        } else {
            format!("Compiled & Executed ({:.3} ms)", self.avg_frame_ms)
        };

        let eff_adapter = if !self.sampler.active_adapter_name.is_empty() {
            self.sampler.active_adapter_name.clone()
        } else {
            adapter_name.to_string()
        };

        GlassDiagnostics {
            render_mode: render_mode.to_string(),
            active_backend: active_backend.to_string(),
            active_shader: active_shader.to_string(),
            active_material: preset.label().to_string(),
            backdrop_valid,
            backdrop_source: self.sampler.capture_source.to_string(),
            capture_status: capture_status.to_string(),
            refraction_status: refraction_status.to_string(),
            capture_resolution: self.sampler.output_resolution(),
            backdrop_crop_size: self.sampler.backdrop_size(),
            last_capture_ms_ago,
            capture_fps: self.sampler.capture_fps,
            shader_status,
            effective_params: self.last_effective_params.clone(),
            adapter_name: eff_adapter,
            composition_alpha_mode: "DXGI_ALPHA_MODE_PREMULTIPLIED (DComp)".to_string(),
            texture_memory_kb: mem_kb,
            avg_frame_ms: self.avg_frame_ms,
            fallback_active,
            fallback_reason,
        }
    }

    pub fn set_monitor_index(&mut self, monitor_index: usize) {
        if self.sampler.monitor_index != monitor_index {
            let sf = self.sampler.synthetic_fallback;
            self.sampler = BackdropSampler::new(monitor_index);
            self.sampler.synthetic_fallback = sf;
        }
    }

    pub fn release_backdrop_caches(&mut self) {
        self.sampler.reset();
        self.blur_tex_a = None;
        self.blur_rtv_a = None;
        self.blur_srv_a = None;
        self.blur_tex_b = None;
        self.blur_rtv_b = None;
        self.blur_srv_b = None;
        self.blur_w = 0;
        self.blur_h = 0;
        self.out_slots = [None, None];
    }

    fn ensure_blur_pool(&mut self, dev: &ID3D11Device, w: u32, h: u32) -> Result<()> {
        let bw = (w / 2).max(32);
        let bh = (h / 2).max(32);
        if self.blur_w == bw && self.blur_h == bh && self.blur_rtv_a.is_some() && self.blur_rtv_b.is_some() {
            return Ok(());
        }

        let make_rt = || -> Result<(ID3D11Texture2D, ID3D11RenderTargetView, ID3D11ShaderResourceView)> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: bw,
                Height: bh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..Default::default()
            };
            unsafe {
                let mut tex_opt: Option<ID3D11Texture2D> = None;
                dev.CreateTexture2D(&desc, None, Some(&mut tex_opt))?;
                let tex = tex_opt.expect("blur tex");
                let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
                dev.CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))?;
                let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
                dev.CreateShaderResourceView(&tex, None, Some(&mut srv_opt))?;
                Ok((tex, rtv_opt.expect("blur rtv"), srv_opt.expect("blur srv")))
            }
        };

        let (ta, ra, sa) = make_rt()?;
        let (tb, rb, sb) = make_rt()?;
        self.blur_tex_a = Some(ta);
        self.blur_rtv_a = Some(ra);
        self.blur_srv_a = Some(sa);
        self.blur_tex_b = Some(tb);
        self.blur_rtv_b = Some(rb);
        self.blur_srv_b = Some(sb);
        self.blur_w = bw;
        self.blur_h = bh;
        Ok(())
    }

    fn write_cb<T: Copy>(ctx: &ID3D11DeviceContext, buf: &ID3D11Buffer, val: &T) {
        unsafe {
            let mut mapped = Default::default();
            if ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_ok() {
                std::ptr::copy_nonoverlapping(val as *const T as *const u8, mapped.pData as *mut u8, size_of::<T>());
                ctx.Unmap(buf, 0);
            }
        }
    }

    /// Renders the optical Liquid Glass shell into a cached GPU offscreen texture shared
    /// cleanly with Direct2D (`CreateBitmapFromDxgiSurface`), avoiding raw D3D11 interference
    /// with the swap chain backbuffer while keeping 100% zero-readback GPU execution.
    pub fn render_to_d2d_bitmap(
        &mut self,
        dev: &RenderDevice,
        slot_idx: usize,
        req: &GlassDrawRequest,
    ) -> Result<ID2D1Bitmap> {
        let slot_i = slot_idx.min(1);
        let w = dev.width_px.max(1);
        let h = dev.height_px.max(1);
        let dpi_i = dev.dpi.round() as i32;

        let needs_alloc = match self.out_slots[slot_i] {
            Some(ref s) => s.w != w || s.h != h || s.dpi_i != dpi_i,
            None => true,
        };
        if needs_alloc {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..Default::default()
            };
            unsafe {
                let mut tex_opt: Option<ID3D11Texture2D> = None;
                dev.d3d_device.CreateTexture2D(&desc, None, Some(&mut tex_opt))?;
                let tex = tex_opt.expect("glass out tex");
                let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
                dev.d3d_device.CreateRenderTargetView(&tex, None, Some(&mut rtv_opt))?;
                let rtv = rtv_opt.expect("glass out rtv");
                let surface: IDXGISurface = tex.cast()?;
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dev.dpi,
                    dpiY: dev.dpi,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    ..Default::default()
                };
                let bmp = dev.d2d_context.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
                self.out_slots[slot_i] = Some(GlassOutSlot {
                    _tex: tex,
                    rtv,
                    bmp,
                    w,
                    h,
                    dpi_i,
                });
            }
        }

        let rtv = self.out_slots[slot_i].as_ref().unwrap().rtv.clone();
        self.render_to_rtv(&dev.d3d_device, &rtv, req, true)?;
        let bmp = self.out_slots[slot_i].as_ref().unwrap().bmp.clone();
        Ok(bmp.into())
    }

    /// Renders onto a provided `ID3D11RenderTargetView`.
    pub fn render_to_rtv(
        &mut self,
        d3d_device: &ID3D11Device,
        target_rtv: &ID3D11RenderTargetView,
        req: &GlassDrawRequest,
        clear_first: bool,
    ) -> Result<()> {
        unsafe {
            let ctx = d3d_device.GetImmediateContext()?;
            let canvas_w = req.canvas_px.0.max(1);
            let canvas_h = req.canvas_px.1.max(1);

            if clear_first {
                ctx.ClearRenderTargetView(target_rtv, &[0.0, 0.0, 0.0, 0.0]);
            }

            if req.alpha_mul <= 0.005 || req.main_rect.w <= 1.0 || req.main_rect.h <= 1.0 {
                return Ok(());
            }

            let use_backdrop = req.tier != ResolvedQualityTier::Eco
                && !is_external_capture_paused();
            if use_backdrop {
                let min_interval = if req.tier == ResolvedQualityTier::Ultra { 16 } else { 33 };
                self.sampler.sample_region(
                    d3d_device,
                    &ctx,
                    req.screen_origin_px,
                    (canvas_w, canvas_h),
                    min_interval,
                );
            } else {
                self.sampler.release_duplication();
            }

            let has_backdrop = use_backdrop && self.sampler.has_backdrop();
            if has_backdrop && req.profile.blur_radius > 0.5 {
                let _ = self.ensure_blur_pool(d3d_device, canvas_w, canvas_h);
            }

            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs_fullscreen, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler_linear.clone())]));

            // Pass 1-2/4: Separable Kawase/Gaussian blur into half-res pool
            let mut blur_srv: Option<ID3D11ShaderResourceView> = self.sampler.srv().cloned();
            if has_backdrop
                && req.profile.blur_radius > 0.5
                && self.blur_rtv_a.is_some()
                && self.blur_rtv_b.is_some()
            {
                let vp_blur = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: self.blur_w as f32,
                    Height: self.blur_h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                ctx.RSSetViewports(Some(&[vp_blur]));
                ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
                ctx.PSSetShader(&self.ps_blur, None);

                let passes = if req.tier == ResolvedQualityTier::Ultra { 2 } else { 1 };
                for p in 0..passes {
                    let radius = req.profile.blur_radius * (if p == 0 { 1.0 } else { 1.45 });
                    // Horizontal blur: input -> A
                    if let (Some(src), Some(rtv_a)) = (blur_srv.clone(), self.blur_rtv_a.clone()) {
                        let inv = [1.0 / self.blur_w as f32, 1.0 / self.blur_h as f32];
                        Self::write_cb(&ctx, &self.cb_blur, &BlurCB {
                            inv_tex_size: inv,
                            dir: [1.0, 0.0],
                            radius,
                            _pad: [0.0; 3],
                        });
                        ctx.OMSetRenderTargets(Some(&[Some(rtv_a)]), None);
                        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_blur.clone())]));
                        ctx.PSSetShaderResources(0, Some(&[Some(src)]));
                        ctx.Draw(3, 0);
                        ctx.PSSetShaderResources(0, Some(&[None]));
                    }
                    // Vertical blur: A -> B
                    if let (Some(srv_a), Some(rtv_b)) = (self.blur_srv_a.clone(), self.blur_rtv_b.clone()) {
                        let inv = [1.0 / self.blur_w as f32, 1.0 / self.blur_h as f32];
                        Self::write_cb(&ctx, &self.cb_blur, &BlurCB {
                            inv_tex_size: inv,
                            dir: [0.0, 1.0],
                            radius,
                            _pad: [0.0; 3],
                        });
                        ctx.OMSetRenderTargets(Some(&[Some(rtv_b)]), None);
                        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_blur.clone())]));
                        ctx.PSSetShaderResources(0, Some(&[Some(srv_a)]));
                        ctx.Draw(3, 0);
                        ctx.PSSetShaderResources(0, Some(&[None]));
                        blur_srv = self.blur_srv_b.clone();
                    }
                }
            }

            // Pass Final: Optical Liquid Glass SDF + refraction + dispersion + Fresnel + shadow
            let s = req.scale.max(0.5);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: canvas_w as f32,
                Height: canvas_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetRenderTargets(Some(&[Some(target_rtv.clone())]), None);
            ctx.OMSetBlendState(&self.blend_premul, None, 0xFFFF_FFFF);

            let dr = req.drop_rect.unwrap_or(CapsuleRect { x: 0.0, y: 0.0, w: 0.0, h: 0.0, radius: 0.0 });
            let main_r = req.main_rect.radius.min(req.profile.corner_curvature.max(8.0));
            let cb = GlassCB {
                canvas_size: [canvas_w as f32, canvas_h as f32],
                backdrop_size: [
                    self.sampler.backdrop_size().0.max(1) as f32,
                    self.sampler.backdrop_size().1.max(1) as f32,
                ],
                main_rect: [
                    req.main_rect.x * s,
                    req.main_rect.y * s,
                    req.main_rect.w * s,
                    req.main_rect.h * s,
                ],
                drop_rect: [dr.x * s, dr.y * s, dr.w * s, dr.h * s],
                shape_meta: [
                    main_r * s,
                    dr.radius * s,
                    req.edge_mode as u32 as f32,
                    req.meniscus,
                ],
                optical_a: [
                    req.profile.refraction_intensity,
                    req.profile.transparency,
                    req.profile.tint_strength,
                    req.profile.edge_thickness,
                ],
                optical_b: [
                    req.profile.reflection_intensity,
                    req.profile.chromatic_dispersion,
                    req.profile.shadow_intensity,
                    req.alpha_mul,
                ],
                tint_flags: [
                    req.profile.tint_color[0] as f32 / 255.0,
                    req.profile.tint_color[1] as f32 / 255.0,
                    req.profile.tint_color[2] as f32 / 255.0,
                    if req.profile.adaptive_contrast { 1.0 } else { 0.0 },
                ],
                accent_anim: [
                    req.accent_rgb[0] as f32 / 255.0,
                    req.accent_rgb[1] as f32 / 255.0,
                    req.accent_rgb[2] as f32 / 255.0,
                    req.hover_sheen_x,
                ],
                sampling: [
                    0.0,
                    0.0,
                    (req.profile.blur_radius / 32.0).clamp(0.0, 1.0),
                    if !has_backdrop {
                        0.0
                    } else if req.self_occlude {
                        2.0
                    } else {
                        1.0
                    },
                ],
                extra: [
                    req.tier.as_u32() as f32,
                    req.ambient_tint_alpha,
                    req.profile.corner_curvature,
                    s,
                ],
                extra2: [
                    req.profile.specular_intensity,
                    if req.profile.preset == GlassMaterialPreset::PureBlack { 1.0 } else { 0.0 },
                    if req.debug_raw_backdrop { 1.0 } else { 0.0 },
                    0.0,
                ],
            };
            self.last_effective_params = format!(
                "Opac:{:.0}% Trans:{:.0}% Refr:{:.0}% Blur:{:.0}px Tint:{:.0}% Fres:{:.0}% Spec:{:.0}% Disp:{:.0}%",
                req.alpha_mul * 100.0,
                req.profile.transparency * 100.0,
                req.profile.refraction_intensity * 100.0,
                req.profile.blur_radius,
                req.profile.tint_strength * 100.0,
                req.profile.reflection_intensity * 100.0,
                req.profile.specular_intensity * 100.0,
                req.profile.chromatic_dispersion * 100.0,
            );
            let t_draw = Instant::now();
            Self::write_cb(&ctx, &self.cb_glass, &cb);

            ctx.PSSetShader(&self.ps_glass, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_glass.clone())]));
            ctx.PSSetShaderResources(
                0,
                Some(&[self.sampler.srv().cloned(), blur_srv]),
            );
            ctx.Draw(3, 0);

            // Unbind SRVs and RTVs so Direct2D can draw cleanly onto the same surface immediately after
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(None, None);
            ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);

            let dt_ms = t_draw.elapsed().as_secs_f32() * 1000.0;
            self.avg_frame_ms = if self.avg_frame_ms <= 0.001 {
                dt_ms
            } else {
                self.avg_frame_ms * 0.85 + dt_ms * 0.15
            };
            self.last_tier = req.tier;
            self.last_shader_ok = true;
        }
        Ok(())
    }

    /// Resolves effective geometry style taking Island notch-peek rules into account.
    pub fn resolve_island_edge_mode(profile: &GlassAppearanceProfile, rect_y: f32) -> GlassEdgeMode {
        match profile.geometry_style {
            GeometryStyle::EdgeConnected if rect_y <= 2.5 => GlassEdgeMode::TopNotch,
            GeometryStyle::EdgeConnected if rect_y <= 14.0 => GlassEdgeMode::TopNotch,
            _ => GlassEdgeMode::Floating,
        }
    }

    pub fn resolve_taskbar_edge_mode(profile: &GlassAppearanceProfile) -> GlassEdgeMode {
        match profile.geometry_style {
            GeometryStyle::EdgeConnected => GlassEdgeMode::BottomNotch,
            GeometryStyle::Floating => GlassEdgeMode::Floating,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::GlassMaterialPreset;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION,
    };

    #[test]
    fn adaptive_quality_switches_by_battery_and_load() {
        assert_eq!(
            resolve_quality_tier(
                GlassQualityMode::Auto,
                QualitySignals {
                    on_battery: false,
                    battery_pct: Some(90),
                    cpu_pct: 12.0,
                    gpu_pct: 8.0,
                    fullscreen_game: false,
                    is_visible: true,
                }
            ),
            ResolvedQualityTier::Ultra
        );
        assert_eq!(
            resolve_quality_tier(
                GlassQualityMode::Auto,
                QualitySignals {
                    on_battery: true,
                    battery_pct: Some(60),
                    cpu_pct: 20.0,
                    gpu_pct: 15.0,
                    fullscreen_game: false,
                    is_visible: true,
                }
            ),
            ResolvedQualityTier::Balanced
        );
        assert_eq!(
            resolve_quality_tier(
                GlassQualityMode::Auto,
                QualitySignals {
                    on_battery: true,
                    battery_pct: Some(18),
                    cpu_pct: 20.0,
                    gpu_pct: 15.0,
                    fullscreen_game: false,
                    is_visible: true,
                }
            ),
            ResolvedQualityTier::Eco
        );
        assert_eq!(
            resolve_quality_tier(
                GlassQualityMode::Auto,
                QualitySignals {
                    on_battery: false,
                    battery_pct: None,
                    cpu_pct: 10.0,
                    gpu_pct: 10.0,
                    fullscreen_game: true,
                    is_visible: true,
                }
            ),
            ResolvedQualityTier::Eco
        );
    }

    #[test]
    fn hlsl_shaders_compile_and_refract_synthetic_backdrop_on_warp() {
        unsafe {
            let mut dev_opt: Option<ID3D11Device> = None;
            let mut ctx_opt: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev_opt),
                None,
                Some(&mut ctx_opt),
            )
            .expect("WARP D3D11 device");
            let dev = dev_opt.unwrap();
            let ctx = ctx_opt.unwrap();

            let mut engine = LiquidGlassEngine::new(&dev, 0).expect("compile HLSL glass shaders");
            engine
                .sampler
                .ensure_synthetic_backdrop(&dev, 320, 120)
                .expect("synthetic backdrop");

            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: 320,
                Height: 120,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut rt_tex: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex)).unwrap();
            let rt_tex = rt_tex.unwrap();
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            dev.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv)).unwrap();
            let rtv = rtv.unwrap();

            let mut prof = GlassAppearanceProfile::default_taskbar();
            prof.apply_preset(GlassMaterialPreset::CrystalGlass);

            let req = GlassDrawRequest {
                main_rect: CapsuleRect { x: 20.0, y: 20.0, w: 280.0, h: 80.0, radius: 22.0 },
                drop_rect: None,
                edge_mode: GlassEdgeMode::Floating,
                meniscus: 0.0,
                alpha_mul: 1.0,
                accent_rgb: [90, 175, 255],
                hover_sheen_x: 0.5,
                screen_origin_px: (0, 0),
                canvas_px: (320, 120),
                scale: 1.0,
                profile: prof,
                tier: ResolvedQualityTier::Ultra,
                ambient_tint_alpha: 0.14,
                self_occlude: false,
                debug_raw_backdrop: false,
            };

            engine.render_to_rtv(&dev, &rtv, &req, true).expect("render optical glass");

            // Read back a row via staging texture to verify non-uniform refraction + Fresnel output
            let stg_desc = D3D11_TEXTURE2D_DESC {
                Width: 320,
                Height: 120,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut stg_tex: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&stg_desc, None, Some(&mut stg_tex)).unwrap();
            let stg_tex = stg_tex.unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);

            let mut mapped = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
            let row_ptr = (mapped.pData as *const u8).add((60 * mapped.RowPitch) as usize);
            let row = std::slice::from_raw_parts(row_ptr, 320 * 4);
            let center_px = &row[160 * 4..160 * 4 + 4];
            let edge_px = &row[21 * 4..21 * 4 + 4];
            let outside_px = &row[2 * 4..2 * 4 + 4];
            assert!(center_px[3] > 120, "glass interior must be opaque/translucent");
            assert_ne!(center_px, edge_px, "curved Fresnel edge should differ visually from interior");
            assert_eq!(outside_px[3], 0, "far corner outside shadow should remain transparent");
            ctx.Unmap(&stg_tex, 0);
        }
    }

    #[test]
    fn self_occlude_perimeter_mode_renders_without_feedback_on_warp() {
        unsafe {
            let mut dev_opt: Option<ID3D11Device> = None;
            let mut ctx_opt: Option<ID3D11DeviceContext> = None;
            let hr = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev_opt),
                None,
                Some(&mut ctx_opt),
            );
            if hr.is_err() || dev_opt.is_none() {
                return;
            }
            let dev = dev_opt.unwrap();
            let ctx = ctx_opt.unwrap();
            let mut engine = LiquidGlassEngine::new(&dev, 0).expect("engine compiles on WARP");
            engine
                .sampler
                .ensure_synthetic_backdrop(&dev, 320, 120)
                .expect("synthetic backdrop");

            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: 320,
                Height: 120,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut rt_tex: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex)).unwrap();
            let rt_tex = rt_tex.unwrap();
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            dev.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv)).unwrap();
            let rtv = rtv.unwrap();

            let mut prof = GlassAppearanceProfile::default_taskbar();
            prof.apply_preset(GlassMaterialPreset::CrystalGlass);

            let req = GlassDrawRequest {
                main_rect: CapsuleRect { x: 20.0, y: 20.0, w: 280.0, h: 80.0, radius: 22.0 },
                drop_rect: None,
                edge_mode: GlassEdgeMode::Floating,
                meniscus: 0.0,
                alpha_mul: 1.0,
                accent_rgb: [90, 175, 255],
                hover_sheen_x: 0.5,
                screen_origin_px: (0, 0),
                canvas_px: (320, 120),
                scale: 1.0,
                profile: prof,
                tier: ResolvedQualityTier::Ultra,
                ambient_tint_alpha: 0.14,
                self_occlude: true,
                debug_raw_backdrop: false,
            };

            engine
                .render_to_rtv(&dev, &rtv, &req, true)
                .expect("render optical glass with self_occlude");

            let stg_desc = D3D11_TEXTURE2D_DESC {
                Width: 320,
                Height: 120,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut stg_tex: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&stg_desc, None, Some(&mut stg_tex)).unwrap();
            let stg_tex = stg_tex.unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);

            let mut mapped = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
            let row_ptr = (mapped.pData as *const u8).add((60 * mapped.RowPitch) as usize);
            let row = std::slice::from_raw_parts(row_ptr, 320 * 4);
            let center_px = &row[160 * 4..160 * 4 + 4];
            let edge_px = &row[21 * 4..21 * 4 + 4];
            let outside_px = &row[2 * 4..2 * 4 + 4];
            // In self_occlude (IncludeIsland WDA_NONE) Clear/Crystal mode, center stays transparent so DWM
            // desktop content shines cleanly through without smearing, while curved edge refracts strongly.
            assert!(center_px[3] < 95, "Clear/Crystal WDA_NONE center must stay clear transparent, got alpha={}", center_px[3]);
            assert!(edge_px[3] > 180, "curved edge refraction rim must be crisp & strong in production IncludeIsland mode, got {}", edge_px[3]);
            assert_eq!(outside_px[3], 0, "far corner outside shadow should remain transparent");
            ctx.Unmap(&stg_tex, 0);

            // Verify 0% vs 100% refraction produces measurable pixel difference along curved edge + corners
            let mut cb_req = req.clone();
            cb_req.self_occlude = false;
            engine.sampler.ensure_pattern_backdrop(&dev, BackdropTestPattern::Checkerboard, 320, 120).unwrap();
            cb_req.profile.refraction_intensity = 0.0;
            engine.render_to_rtv(&dev, &rtv, &cb_req, true).unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);
            let mut m_r0 = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut m_r0)).unwrap();
            let row_r0 = std::slice::from_raw_parts((m_r0.pData as *const u8).add((32 * m_r0.RowPitch) as usize), 320 * 4).to_vec();
            ctx.Unmap(&stg_tex, 0);

            cb_req.profile.refraction_intensity = 1.0;
            engine.render_to_rtv(&dev, &rtv, &cb_req, true).unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);
            let mut m_r1 = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut m_r1)).unwrap();
            let row_r1 = std::slice::from_raw_parts((m_r1.pData as *const u8).add((32 * m_r1.RowPitch) as usize), 320 * 4).to_vec();
            ctx.Unmap(&stg_tex, 0);
            let max_edge_diff: u32 = (22..42)
                .map(|x| {
                    let i = x * 4;
                    row_r0[i].abs_diff(row_r1[i]) as u32
                        + row_r0[i + 1].abs_diff(row_r1[i + 1]) as u32
                        + row_r0[i + 2].abs_diff(row_r1[i + 2]) as u32
                })
                .max()
                .unwrap_or(0);
            assert!(max_edge_diff > 40, "changing refraction 0%->100% must visibly shift edge pixels across curved bezel (max_diff={})", max_edge_diff);

            // Verify debug_raw_backdrop displays raw backdrop directly with cyan edge indicator
            let mut dbg_req = cb_req.clone();
            dbg_req.debug_raw_backdrop = true;
            engine.render_to_rtv(&dev, &rtv, &dbg_req, true).unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);
            let mut m_dbg = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut m_dbg)).unwrap();
            let dbg_edge = std::slice::from_raw_parts((m_dbg.pData as *const u8).add((60 * m_dbg.RowPitch) as usize), 320 * 4)[20 * 4..20 * 4 + 4].to_vec();
            ctx.Unmap(&stg_tex, 0);
            assert!(dbg_edge[3] > 200 && dbg_edge[1] > 100, "debug raw backdrop should render crisp pixels + cyan edge");

            // Also verify 50% opacity cuts direct optical glass alpha accurately (~50%) and DarkLiquidGlass is denser
            let mut dark_req = req.clone();
            dark_req.profile.apply_preset(GlassMaterialPreset::DarkLiquidGlass);
            engine.render_to_rtv(&dev, &rtv, &dark_req, true).unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);
            let mut m2 = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut m2)).unwrap();
            let row2 = std::slice::from_raw_parts((m2.pData as *const u8).add((60 * m2.RowPitch) as usize), 320 * 4);
            let dark_center = row2[160 * 4 + 3];
            assert!(dark_center > 70, "DarkLiquidGlass should carry visibly deeper tint density than Crystal: {}", dark_center);
            ctx.Unmap(&stg_tex, 0);

            let mut half_req = req;
            half_req.self_occlude = false;
            half_req.alpha_mul = 0.50;
            engine.render_to_rtv(&dev, &rtv, &half_req, true).unwrap();
            ctx.CopyResource(&stg_tex, &rt_tex);
            let mut m3 = Default::default();
            ctx.Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut m3)).unwrap();
            let row3 = std::slice::from_raw_parts((m3.pData as *const u8).add((60 * m3.RowPitch) as usize), 320 * 4);
            let half_alpha = row3[160 * 4 + 3];
            assert!(half_alpha >= 95 && half_alpha <= 145, "50% opacity must render true ~50% alpha, got {}", half_alpha);
            ctx.Unmap(&stg_tex, 0);
        }
    }

    #[test]
    fn diagnostics_truthfully_distinguish_optical_pureblack_and_fallback() {
        let Ok(mut dev_opt) = (unsafe {
            let mut d = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d),
                None,
                None,
            ).map(|_| d)
        }) else { return; };
        let Some(dev) = dev_opt.take() else { return; };
        let mut eng = LiquidGlassEngine::new(&dev, 0).expect("engine");
        let d_fallback = eng.diagnostics(
            "WARP",
            GlassMaterialPreset::ClearLiquidGlass,
            BackgroundStyle::LiquidGlass,
            GlassQualityMode::Auto,
            true,
        );
        assert!(d_fallback.fallback_active);
        assert!(d_fallback.refraction_status.contains("Fallback"));

        let d_pb = eng.diagnostics(
            "WARP",
            GlassMaterialPreset::PureBlack,
            BackgroundStyle::PureBlack,
            GlassQualityMode::Auto,
            true,
        );
        assert!(!d_pb.fallback_active);
        assert!(d_pb.refraction_status.contains("Pure Black"));

        eng.sampler.synthetic_fallback = true;
        eng.sampler.ensure_synthetic_backdrop(&dev, 128, 64).unwrap();
        let d_syn = eng.diagnostics(
            "WARP",
            GlassMaterialPreset::ClearLiquidGlass,
            BackgroundStyle::LiquidGlass,
            GlassQualityMode::Ultra,
            false,
        );
        assert!(!d_syn.fallback_active);
        assert!(d_syn.active_backend.contains("HLSL Optical SDF"));
    }

    #[test]
    fn external_capture_pause_state_toggles_cleanly() {
        set_external_capture_paused(false);
        assert!(!is_external_capture_paused());
        set_external_capture_paused(true);
        assert!(is_external_capture_paused());
        set_external_capture_paused(false);
        assert!(!is_external_capture_paused());
    }
}
