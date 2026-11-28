//! Real-time optical Liquid Glass rendering engine (D3D11 + HLSL + DXGI Desktop Duplication).
//!
//! Renders physically inspired curved-lens refraction, dual-pass frosted diffusion blur,
//! optional subtle chromatic dispersion, Fresnel edge reflections, top specular highlights,
//! adaptive background luminance contrast, and outer ambient shadows beneath crisp D2D UI.

use crate::core::config::{GeometryStyle, GlassAppearanceProfile, GlassQualityMode};
use crate::render::device::RenderDevice;
use crate::render::geometry::CapsuleRect;
use std::ffi::c_void;
use std::mem::size_of;
use std::time::{Duration, Instant};
use windows::core::{Interface, Result, PCSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Bitmap1, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_RESOURCE_MISC_FLAG, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, IDXGISurface,
    DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY,
};

const WDA_EXCLUDEFROMCAPTURE_FLAG: WINDOW_DISPLAY_AFFINITY = WINDOW_DISPLAY_AFFINITY(0x0000_0011);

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

/// Excludes an application overlay window from screen capture / DXGI duplication
/// so Liquid Glass backdrop sampling never recursively captures xflot itself.
pub fn exclude_window_from_capture(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE_FLAG).is_ok() }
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
    optical_b: [f32; 4],   // reflection_intensity, chromatic_dispersion, shadow_intensity, alpha_mul
    tint_flags: [f32; 4],  // tint_r, tint_g, tint_b, adaptive_contrast (0/1)
    accent_anim: [f32; 4], // accent_r, accent_g, accent_b, hover_sheen_x
    sampling: [f32; 4],    // origin_x, origin_y, blur_mix, tier_and_ambient (packed or tier)
    extra: [f32; 4],       // tier, ambient_tint_alpha, corner_curvature, scale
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
    float4 opticalB;    // reflection, dispersion, shadow_intensity, alpha_mul
    float4 tintFlags;   // tint_r, tint_g, tint_b, adaptive_contrast
    float4 accentAnim;  // accent_r, accent_g, accent_b, hover_sheen_x
    float4 sampling;    // origin_x, origin_y, blur_mix, has_backdrop
    float4 extra;       // tier, ambient_tint_alpha, corner_curvature, scale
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

// Smooth top-edge or bottom-edge concave shoulder fillet notch SDF.
float sdGlassShape(float2 pos) {
    float2 mc = mainRect.xy + mainRect.zw * 0.5;
    float2 mb = mainRect.zw * 0.5;
    float mr = clamp(shapeMeta.x, 1.0, min(mb.x, mb.y));
    float edgeMode = shapeMeta.z;
    float scale = max(1.0, extra.w);

    float dMain = sdRoundedBox(pos - mc, mb, mr);

    if (edgeMode > 0.5 && edgeMode < 1.5) {
        // Top notch flush to y = 0 with curved shoulder ears
        float shoulder = clamp(10.0 * scale, 5.0, min(18.0 * scale, mainRect.z * 0.25));
        float2 topCenter = float2(mc.x, (mainRect.y + mainRect.w) * 0.5 - 6.0 * scale);
        float2 topHalf = float2(mb.x, (mainRect.y + mainRect.w) * 0.5 + 6.0 * scale);
        float dBar = sdRoundedBox(pos - topCenter, topHalf, mr);
        dMain = min(dMain, dBar);

        // Concave left & right top ears at (x0 - shoulder, shoulder) and (x1 + shoulder, shoulder)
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
        // Bottom notch flush to y = canvasSize.y with curved shoulder ears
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

float3 sampleBackdrop(float2 screenPx, float blurMix) {
    float2 uv = (screenPx - sampling.xy) / max(backdropSize, float2(1.0, 1.0));
    uv = clamp(uv, 0.002, 0.998);
    float3 sharpCol = sharpTex.SampleLevel(linSamp, uv, 0).rgb;
    float3 blurCol  = blurTex.SampleLevel(linSamp, uv, 0).rgb;
    return lerp(sharpCol, blurCol, blurMix);
}

float4 main(PSIn input) : SV_Target {
    float2 pos = input.uv * canvasSize;
    float scale = max(1.0, extra.w);
    float d = sdGlassShape(pos);

    float alphaMul = saturate(opticalB.w);
    if (alphaMul <= 0.005) {
        return float4(0, 0, 0, 0);
    }

    // Smooth anti-aliased boundary
    float inside = smoothstep(0.85, -0.85, d);

    // Soft outer ambient shadow outside glass boundary
    float shadowIntensity = saturate(opticalB.z);
    float shadowSpread = 11.0 * scale;
    float shadowAlpha = 0.0;
    if (d > -1.0 && shadowIntensity > 0.001) {
        float yBias = max(0.0, d - 1.0 * scale);
        shadowAlpha = exp(-(yBias * yBias) / max(8.0, shadowSpread * shadowSpread * 0.36))
                    * 0.34 * shadowIntensity * (1.0 - inside) * alphaMul;
    }

    if (inside <= 0.001) {
        return float4(0.0, 0.0, 0.0, shadowAlpha);
    }

    // Analytic SDF gradient for curved lens surface normal
    float eps = 1.25;
    float dx = sdGlassShape(pos + float2(eps, 0.0)) - sdGlassShape(pos - float2(eps, 0.0));
    float dy = sdGlassShape(pos + float2(0.0, eps)) - sdGlassShape(pos - float2(0.0, eps));
    float2 grad = float2(dx, dy);
    float gLen = length(grad);
    float2 n2 = (gLen > 1e-4) ? (grad / gLen) : float2(0.0, -1.0);

    // Distance inward from edge defines curved bezel depth profile
    float edgeDepth = max(0.0, -d);
    float bevelWidth = clamp(16.0 * scale, 8.0, min(mainRect.z, mainRect.w) * 0.45);
    float bevelT = saturate(edgeDepth / bevelWidth);
    // Strong lens bend near rounded glass edges, gentle dome in interior
    float lensCurve = pow(1.0 - bevelT, 1.85);
    float domeFactor = 0.18 * (1.0 - bevelT * 0.5);
    float refraction = clamp(opticalA.x, 0.0, 1.0);

    float dispStrength = (lensCurve * 15.0 + domeFactor * 4.0) * refraction * scale;
    float2 refractedPos = pos - n2 * dispStrength;

    float blurMix = saturate(sampling.z);
    float hasBackdrop = sampling.w;
    float tier = extra.x;

    float3 refractedBg = float3(0.08, 0.10, 0.14);
    float3 baseBg = refractedBg;
    if (hasBackdrop > 0.5 && tier > 0.5) {
        float chrom = (tier > 1.5) ? (opticalB.y * 0.032 * (lensCurve + 0.18)) : (opticalB.y * 0.014 * lensCurve);
        if (chrom > 0.0005) {
            float2 dChrom = n2 * (dispStrength * (1.0 + chrom * 28.0));
            float3 colR = sampleBackdrop(pos - dChrom * 1.15, blurMix * 0.92);
            float3 colG = sampleBackdrop(refractedPos, blurMix);
            float3 colB = sampleBackdrop(pos - dChrom * 0.85, blurMix * 0.92);
            refractedBg = float3(colR.r, colG.g, colB.b);
        } else {
            refractedBg = sampleBackdrop(refractedPos, blurMix);
        }
        baseBg = sampleBackdrop(pos, blurMix);
    }

    // Adaptive luminance contrast detection: shift glass veil depending on backdrop brightness
    float bgLum = dot(baseBg, float3(0.2126, 0.7152, 0.0722));
    float3 tintRgb = tintFlags.rgb;
    float tintStr = saturate(opticalA.z);
    float trans = saturate(opticalA.y);

    if (tintFlags.w > 0.5 && hasBackdrop > 0.5) {
        // Ensure legible foreground contrast over bright backdrops while preserving vivid glass depth
        float darkTarget = lerp(0.24, 0.08, saturate(bgLum));
        float3 adaptiveVeil = (bgLum > 0.45)
            ? float3(0.08, 0.10, 0.16)
            : float3(0.86, 0.91, 0.98);
        tintRgb = lerp(tintRgb, adaptiveVeil, (bgLum > 0.45) ? 0.52 : 0.12);
        tintStr = saturate(tintStr + saturate(bgLum - 0.40) * darkTarget + 0.10);
    }

    // Composite refracted background + optical glass body tint + subtle contextual accent wash
    float glassTransmission = lerp(0.24, 0.94, trans);
    float3 bodyCol = lerp(refractedBg, tintRgb, saturate(tintStr * (1.0 - glassTransmission * 0.45)));

    // Subtle internal ambient accent gradient near top
    float normY = saturate((pos.y - mainRect.y) / max(mainRect.w, 1.0));
    float ambW = saturate(extra.y) * (1.0 - normY * 0.85);
    bodyCol = lerp(bodyCol, accentAnim.rgb, ambW * 0.32);

    // 3D curved glass normal & Fresnel edge reflections + top specular highlights
    float nz = sqrt(max(0.05, 1.0 - lensCurve * 0.86));
    float3 N = normalize(float3(n2.x * sqrt(1.0 - nz * nz), n2.y * sqrt(1.0 - nz * nz), nz));
    float3 V = float3(0.0, 0.0, 1.0);
    float fresnel = pow(saturate(1.0 - dot(N, V)), 2.65);

    // Primary overhead studio specular highlight + hover-steered sheen
    float sheenX = (accentAnim.w - 0.5) * 0.42;
    float3 Ltop = normalize(float3(sheenX, -0.78, 0.62));
    float3 Htop = normalize(Ltop + V);
    float specTop = pow(saturate(dot(N, Htop)), 26.0);

    // Secondary bottom counter-bounce reflection (subtle crystalline depth)
    float3 Lbot = normalize(float3(-sheenX * 0.5, 0.84, 0.54));
    float3 Hbot = normalize(Lbot + V);
    float specBot = pow(saturate(dot(N, Hbot)), 30.0) * 0.42;

    float refl = saturate(opticalB.x);
    float edgePx = clamp(opticalA.w, 0.5, 3.5) * scale;
    float rimMask = smoothstep(edgePx * 1.45, 0.0, edgeDepth);
    float topWeight = smoothstep(0.35, -0.95, n2.y);
    float botWeight = smoothstep(-0.2, 0.95, n2.y);

    // Crisp rim specular matching NotchPixel glossy pill highlights
    float3 rimColor = lerp(float3(0.84, 0.91, 1.0), float3(1.0, 1.0, 1.0), topWeight);
    float rimGlow = rimMask * (0.20 + 0.68 * topWeight + 0.24 * botWeight) * refl;
    float innerSheen = pow(1.0 - normY, 2.2) * 0.14 * refl;

    float3 finalRgb = bodyCol
        + rimColor * (fresnel * 0.28 * refl + rimGlow * 0.62)
        + float3(1.0, 0.99, 0.98) * ((specTop + specBot) * 0.42 * refl + innerSheen);

    // Preserve deep sleek glass saturation without washing out to flat grey
    finalRgb = saturate(finalRgb);

    float glassAlpha = clamp(lerp(0.96, 0.62, glassTransmission * 0.48) + rimMask * 0.14 * refl, 0.48, 0.98);
    if (hasBackdrop < 0.5 || tier < 0.5) {
        // Eco / no-duplication fallback: rich translucent glass fill so UI stays legible
        glassAlpha = clamp(0.86 + (1.0 - trans) * 0.10, 0.72, 0.96);
    }

    float outA = max(shadowAlpha, inside * glassAlpha * alphaMul);
    float3 outPremul = finalRgb * (inside * glassAlpha * alphaMul);
    return float4(outPremul, outA);
}
"#;

/// Bounded DXGI Desktop Duplication backdrop sampler for zero-readback GPU sampling.
pub struct BackdropSampler {
    monitor_index: usize,
    duplication: Option<IDXGIOutputDuplication>,
    output_w: u32,
    output_h: u32,
    desktop_origin_x: i32,
    desktop_origin_y: i32,
    backdrop_tex: Option<ID3D11Texture2D>,
    backdrop_srv: Option<ID3D11ShaderResourceView>,
    backdrop_w: u32,
    backdrop_h: u32,
    has_valid_frame: bool,
    last_acquire: Instant,
    cooldown_until: Option<Instant>,
    synthetic_mode: bool,
    pub synthetic_fallback: bool,
}

impl BackdropSampler {
    pub fn new(monitor_index: usize) -> Self {
        Self {
            monitor_index,
            duplication: None,
            output_w: 0,
            output_h: 0,
            desktop_origin_x: 0,
            desktop_origin_y: 0,
            backdrop_tex: None,
            backdrop_srv: None,
            backdrop_w: 0,
            backdrop_h: 0,
            has_valid_frame: false,
            last_acquire: Instant::now() - Duration::from_secs(10),
            cooldown_until: None,
            synthetic_mode: false,
            synthetic_fallback: false,
        }
    }

    /// Release desktop duplication resources cleanly (used in `Eco` or hidden idle).
    pub fn release_duplication(&mut self) {
        self.duplication = None;
    }

    /// Force release of all GPU textures (e.g., on device lost or when Disabled).
    pub fn reset(&mut self) {
        self.duplication = None;
        self.backdrop_tex = None;
        self.backdrop_srv = None;
        self.backdrop_w = 0;
        self.backdrop_h = 0;
        self.has_valid_frame = false;
    }

    pub fn backdrop_size(&self) -> (u32, u32) {
        (self.backdrop_w, self.backdrop_h)
    }

    pub fn has_backdrop(&self) -> bool {
        self.has_valid_frame && self.backdrop_srv.is_some()
    }

    pub fn srv(&self) -> Option<&ID3D11ShaderResourceView> {
        self.backdrop_srv.as_ref()
    }

    /// Populate a crisp synthetic wallpaper-like backdrop on GPU for headless exports / unit tests
    /// or environments where DXGI Desktop Duplication is restricted (WARP / RDP / UAC).
    pub fn ensure_synthetic_backdrop(
        &mut self,
        dev: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> Result<()> {
        let w = w.max(64);
        let h = h.max(64);
        if self.synthetic_mode && self.backdrop_w == w && self.backdrop_h == h && self.has_valid_frame {
            return Ok(());
        }

        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let fy = y as f32 / h as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                // Vibrant macOS/Windows-inspired gradient mesh + crisp app icon stripes for refraction visibility
                let wave = (fx * 9.0 + fy * 4.5).sin() * 0.5 + 0.5;
                let band = if ((x / 24) + (y / 24)) % 2 == 0 { 1.0 } else { 0.84 };
                let accent_orb = {
                    let dx = fx - 0.52;
                    let dy = fy - 0.44;
                    (-(dx * dx * 8.0 + dy * dy * 10.0)).exp()
                };
                let r = ((38.0 + 138.0 * fx + 62.0 * accent_orb + 26.0 * wave) * band).clamp(0.0, 255.0) as u8;
                let g = ((76.0 + 96.0 * (1.0 - fy) + 84.0 * accent_orb) * band).clamp(0.0, 255.0) as u8;
                let b = ((146.0 + 94.0 * fy + 48.0 * wave) * band).clamp(0.0, 255.0) as u8;
                let idx = ((y * w + x) * 4) as usize;
                data[idx] = b;
                data[idx + 1] = g;
                data[idx + 2] = r;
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

    fn init_duplication(&mut self, dev: &ID3D11Device) -> bool {
        if let Some(until) = self.cooldown_until {
            if Instant::now() < until {
                return false;
            }
        }
        unsafe {
            let Ok(dxgi_dev) = dev.cast::<IDXGIDevice>() else {
                self.cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                return false;
            };
            let Ok(adapter) = dxgi_dev.GetAdapter() else {
                self.cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                return false;
            };

            let mut out_opt = adapter.EnumOutputs(self.monitor_index as u32).ok();
            if out_opt.is_none() {
                out_opt = adapter.EnumOutputs(0).ok();
            }
            let Some(output) = out_opt else {
                self.cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                return false;
            };

            if let Ok(desc) = output.GetDesc() {
                let r = desc.DesktopCoordinates;
                self.desktop_origin_x = r.left;
                self.desktop_origin_y = r.top;
                self.output_w = (r.right - r.left).max(1) as u32;
                self.output_h = (r.bottom - r.top).max(1) as u32;
            }

            let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                self.cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                return false;
            };

            match output1.DuplicateOutput(dev) {
                Ok(dupl) => {
                    self.duplication = Some(dupl);
                    self.cooldown_until = None;
                    true
                }
                Err(_) => {
                    self.cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                    false
                }
            }
        }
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
            let _ = self.ensure_synthetic_backdrop(dev, size_px.0, size_px.1);
            return self.has_valid_frame;
        }
        let now = Instant::now();
        if self.has_valid_frame
            && !self.synthetic_mode
            && self.backdrop_w == size_px.0.max(64)
            && self.backdrop_h == size_px.1.max(64)
            && now.duration_since(self.last_acquire).as_millis() < min_interval_ms as u128
        {
            return true;
        }
        self.last_acquire = now;

        if self.duplication.is_none() && !self.init_duplication(dev) {
            return self.has_valid_frame;
        }
        if self.ensure_cropped_texture(dev, size_px.0, size_px.1).is_err() {
            return false;
        }

        let Some(dupl) = self.duplication.take() else {
            return self.has_valid_frame;
        };

        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            let acq = dupl.AcquireNextFrame(0, &mut info, &mut res);
            match acq {
                Ok(()) => {
                    if let Some(desktop_res) = res {
                        if let Ok(src_tex) = desktop_res.cast::<ID3D11Texture2D>() {
                            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                            src_tex.GetDesc(&mut src_desc);
                            let rel_x = origin_px.0 - self.desktop_origin_x;
                            let rel_y = origin_px.1 - self.desktop_origin_y;
                            let dst_w = self.backdrop_w as i32;
                            let dst_h = self.backdrop_h as i32;

                            let src_l = rel_x.clamp(0, src_desc.Width as i32);
                            let src_t = rel_y.clamp(0, src_desc.Height as i32);
                            let src_r = (rel_x + dst_w).clamp(0, src_desc.Width as i32);
                            let src_b = (rel_y + dst_h).clamp(0, src_desc.Height as i32);

                            if src_r > src_l && src_b > src_t {
                                if let Some(ref dst_tex) = self.backdrop_tex {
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
                                        &src_tex,
                                        0,
                                        Some(&box_region),
                                    );
                                    self.has_valid_frame = true;
                                }
                            }
                        }
                    }
                    let _ = dupl.ReleaseFrame();
                    self.duplication = Some(dupl);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    // Screen unchanged: keep cached backdrop texture!
                    self.duplication = Some(dupl);
                }
                Err(e)
                    if e.code() == DXGI_ERROR_ACCESS_LOST
                        || e.code() == DXGI_ERROR_ACCESS_DENIED
                        || e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
                        || e.code() == DXGI_ERROR_UNSUPPORTED =>
                {
                    self.cooldown_until = Some(Instant::now() + Duration::from_secs(2));
                }
                Err(_) => {
                    self.cooldown_until = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
        self.has_valid_frame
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
            })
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

            let use_backdrop = req.tier != ResolvedQualityTier::Eco;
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
                    if has_backdrop { 1.0 } else { 0.0 },
                ],
                extra: [
                    req.tier.as_u32() as f32,
                    req.ambient_tint_alpha,
                    req.profile.corner_curvature,
                    s,
                ],
            };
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
}
