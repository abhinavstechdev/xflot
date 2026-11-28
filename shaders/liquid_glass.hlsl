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

    float eps = 1.2;
    float dx = sdGlassShape(pos + float2(eps, 0.0)) - sdGlassShape(pos - float2(eps, 0.0));
    float dy = sdGlassShape(pos + float2(0.0, eps)) - sdGlassShape(pos - float2(0.0, eps));
    float2 grad = float2(dx, dy);
    float gLen = length(grad);
    float2 n2 = (gLen > 1e-4) ? (grad / gLen) : float2(0.0, -1.0);

    float edgeDepth = max(0.0, -d);
    float rimWidth = clamp(lerp(13.0, 24.0, saturate(opticalA.w / 3.5)) * scale, 11.0, min(mainRect.z, mainRect.w) * 0.44);
    float rimT = saturate(edgeDepth / rimWidth);
    float bevelSlope = pow(1.0 - smoothstep(0.0, 1.0, rimT), 1.85);

    float refraction = clamp(opticalA.x, 0.0, 1.0);
    float2 mCenter = mainRect.xy + mainRect.zw * 0.5;
    float2 radialDir = pos - mCenter;
    float radialLen = length(radialDir);
    float2 radialN = (radialLen > 1e-3) ? (radialDir / radialLen) : n2;

    float dispPx = bevelSlope * 18.0 * refraction * scale;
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
        float3 bodyCol = lerp(refractedBg, tintLayerRgb, effectiveTint);
        bodyCol = lerp(bodyCol, accentAnim.rgb, ambW);
        outRgb = saturate(bodyCol + edgeLight);
        glassAlpha = clamp(lerp(0.96, 0.99, effectiveTint) * alphaMul, 0.0, 1.0);
    } else if (hasBackdrop > 1.5 && tier > 0.5) {
        float rimZone = smoothstep(0.01, 0.28, bevelSlope);
        float fillBodyAlpha = saturate(effectiveTint + blurMix * (1.0 - trans) * 0.20 + ambW);
        float edgeRefrAlpha = rimZone * saturate(refraction * 0.95 + fresnelMask * 0.45 * reflStr + specTop * 0.50 * specStr);
        glassAlpha = clamp(max(fillBodyAlpha, edgeRefrAlpha), 0.03, 0.98) * alphaMul;

        float3 centerCol = lerp(tintLayerRgb, accentAnim.rgb, ambW);
        float3 rimRefrCol = lerp(refractedBg, tintLayerRgb, effectiveTint * 0.70);
        outRgb = saturate(lerp(centerCol, rimRefrCol, rimZone) + edgeLight);
    } else {
        float fillA = clamp(lerp(0.90, 0.12, trans) + effectiveTint * 0.35, 0.08, 0.94);
        glassAlpha = clamp(max(fillA, rimMask * 0.24 * reflStr), 0.08, 0.95) * alphaMul;
        outRgb = saturate(lerp(tintLayerRgb, accentAnim.rgb, ambW) + edgeLight * 0.7);
    }

    float outA = max(shadowAlpha, inside * glassAlpha);
    float3 outPremul = outRgb * (inside * glassAlpha);
    return float4(outPremul, outA);
}
