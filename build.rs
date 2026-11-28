use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-changed=build/build_counter.json");
    println!("cargo:rerun-if-changed=shaders/fullscreen.hlsl");
    println!("cargo:rerun-if-changed=shaders/blur.hlsl");
    println!("cargo:rerun-if-changed=shaders/liquid_glass.hlsl");
    println!("cargo:rerun-if-env-changed=XFLOT_BUILD_NUMBER");
    println!("cargo:rerun-if-env-changed=XFLOT_RELEASE_CHANNEL");
    println!("cargo:rerun-if-env-changed=XFLOT_EMBED_PAYLOAD_DIR");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    // 1. Read monotonic build counter and release channel
    let counter_path = manifest_dir.join("build").join("build_counter.json");
    let (mut build_num, mut channel) = (101u64, "stable".to_string());
    if let Ok(raw) = fs::read_to_string(&counter_path) {
        if let Some(n) = extract_json_u64(&raw, "build_number") {
            build_num = n;
        }
        if let Some(ch) = extract_json_str(&raw, "channel") {
            channel = ch;
        }
    }
    if let Ok(env_n) = env::var("XFLOT_BUILD_NUMBER") {
        if let Ok(n) = env_n.trim().parse::<u64>() {
            build_num = n;
        }
    }
    if let Ok(env_ch) = env::var("XFLOT_RELEASE_CHANNEL") {
        if !env_ch.trim().is_empty() {
            channel = env_ch.trim().to_string();
        }
    }

    let git_commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "nogit".to_string());

    let timestamp = utc_iso_now();
    let semver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_string());

    println!("cargo:rustc-env=XFLOT_BUILD_NUMBER={}", build_num);
    println!("cargo:rustc-env=XFLOT_BUILD_TIMESTAMP={}", timestamp);
    println!("cargo:rustc-env=XFLOT_GIT_COMMIT={}", git_commit);
    println!("cargo:rustc-env=XFLOT_RELEASE_CHANNEL={}", channel);
    println!("cargo:rustc-env=XFLOT_PKG_VERSION={}", semver);

    // 2. Generate crisp multi-size xflot.ico icon resource
    let res_dir = manifest_dir.join("resources");
    let _ = fs::create_dir_all(&res_dir);
    let ico_path = res_dir.join("xflot.ico");
    let ico_bytes = generate_xflot_ico();
    let need_write_ico = fs::read(&ico_path).map(|old| old != ico_bytes).unwrap_or(true);
    if need_write_ico {
        let _ = fs::write(&ico_path, &ico_bytes);
    }
    let out_ico = out_dir.join("xflot.ico");
    let _ = fs::write(&out_ico, &ico_bytes);

    // 3. Embed Win32 VERSIONINFO + Application Icon into Windows executables
    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        let (maj, min, pat) = parse_ver(&semver);
        let b16 = (build_num & 0xFFFF) as u32;
        let rc_path = out_dir.join("xflot_res.rc");
        let ico_escaped = out_ico.to_string_lossy().replace('\\', "\\\\");
        let rc_text = format!(
            "1 ICON \"{}\"\n\
             1 VERSIONINFO\n\
             FILEVERSION {maj},{min},{pat},{b16}\n\
             PRODUCTVERSION {maj},{min},{pat},{b16}\n\
             FILEOS 0x40004\n\
             FILETYPE 0x1\n\
             BEGIN\n\
               BLOCK \"StringFileInfo\"\n\
               BEGIN\n\
                 BLOCK \"040904B0\"\n\
                 BEGIN\n\
                   VALUE \"CompanyName\", \"xflot\"\n\
                   VALUE \"FileDescription\", \"xflot Dynamic Island, CLI & AI Bridge\"\n\
                   VALUE \"FileVersion\", \"{semver}.{build_num}\"\n\
                   VALUE \"InternalName\", \"xflot\"\n\
                   VALUE \"OriginalFilename\", \"xflot.exe\"\n\
                   VALUE \"ProductName\", \"xflot\"\n\
                   VALUE \"ProductVersion\", \"{semver}+{build_num}.{git_commit}\"\n\
                   VALUE \"BuildNumber\", \"{build_num}\"\n\
                   VALUE \"ReleaseChannel\", \"{channel}\"\n\
                   VALUE \"GitCommit\", \"{git_commit}\"\n\
                 END\n\
               END\n\
               BLOCK \"VarFileInfo\"\n\
               BEGIN\n\
                 VALUE \"Translation\", 0x0409, 1200\n\
               END\n\
             END\n",
            ico_escaped
        );
        if fs::write(&rc_path, rc_text).is_ok() {
            let res_obj = out_dir.join("xflot_res.o");
            for tool in ["windres", "x86_64-w64-mingw32-windres"] {
                if let Ok(st) = Command::new(tool)
                    .arg(&rc_path)
                    .arg("-O")
                    .arg("coff")
                    .arg("-o")
                    .arg(&res_obj)
                    .status()
                {
                    if st.success() && res_obj.exists() {
                        println!("cargo:rustc-link-arg-bins={}", res_obj.display());
                        break;
                    }
                }
            }
        }
    }

    // 4. Optional embedded production payload for standalone xflot-setup-x64.exe
    let payload_rs = out_dir.join("embedded_payload.rs");
    if let Ok(dir_str) = env::var("XFLOT_EMBED_PAYLOAD_DIR") {
        let pdir = PathBuf::from(dir_str);
        if pdir.is_dir() {
            let mut entries = Vec::new();
            collect_files(&pdir, &pdir, &mut entries);
            entries.sort();
            let mut code = String::from("pub static EMBEDDED_FILES: &[(&str, &[u8])] = &[\n");
            for rel in entries {
                let abs = pdir.join(&rel);
                let rel_norm = rel.replace('\\', "/");
                let abs_escaped = abs.to_string_lossy().replace('\\', "\\\\");
                code.push_str(&format!(
                    "    (\"{}\", include_bytes!(r\"{}\")),\n",
                    rel_norm, abs_escaped
                ));
            }
            code.push_str("];\n");
            fs::write(&payload_rs, code).unwrap();
            return;
        }
    }
    fs::write(
        &payload_rs,
        "pub static EMBEDDED_FILES: &[(&str, &[u8])] = &[];\n",
    )
    .unwrap();
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files(root, &p, out);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().to_string());
            }
        }
    }
}

fn parse_ver(s: &str) -> (u32, u32, u32) {
    let mut parts = s.trim().split('.');
    let a = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let b = parts.next().and_then(|p| p.parse().ok()).unwrap_or(2);
    let c = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (a, b, c)
}

fn extract_json_u64(raw: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{}\"", key);
    let pos = raw.find(&pat)?;
    let rest = &raw[pos + pat.len()..];
    let colon = rest.find(':')?;
    let digits: String = rest[colon + 1..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn extract_json_str(raw: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let pos = raw.find(&pat)?;
    let rest = &raw[pos + pat.len()..];
    let colon = rest.find(':')?;
    let after = &rest[colon + 1..];
    let q1 = after.find('"')?;
    let rem = &after[q1 + 1..];
    let q2 = rem.find('"')?;
    Some(rem[..q2].to_string())
}

fn utc_iso_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    // Howard Hinnant civil-from-days algorithm
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let yr = y + if m <= 2 { 1 } else { 0 };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", yr, m, d, hh, mm, ss)
}

/// Generates a clean 32bpp RGBA BMP-in-ICO containing 16x16, 32x32, 48x48, and 64x64 Liquid Glass squircle icons.
fn generate_xflot_ico() -> Vec<u8> {
    let sizes: &[u32] = &[16, 32, 48, 64];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::new();
    for &sz in sizes {
        images.push((sz, build_ico_dib(sz)));
    }

    let count = images.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (count as u32) * 16;
    for (sz, img) in &images {
        out.push(*sz as u8);
        out.push(*sz as u8);
        out.push(0); // colors
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for (_, img) in images {
        out.extend_from_slice(&img);
    }
    out
}

fn build_ico_dib(sz: u32) -> Vec<u8> {
    let xor_bytes = (sz * sz * 4) as usize;
    let mask_stride = ((sz + 31) / 32) * 4;
    let and_bytes = (mask_stride * sz) as usize;

    let mut out = Vec::with_capacity(40 + xor_bytes + and_bytes);
    // BITMAPINFOHEADER (height is doubled for XOR + AND mask)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(sz as i32).to_le_bytes());
    out.extend_from_slice(&((sz * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(xor_bytes as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    let s = sz as f32;
    let half = s * 0.5;
    let box_b = s * 0.44;
    let rad = s * 0.14;

    // DIB rows are bottom-up
    for row in (0..sz).rev() {
        for col in 0..sz {
            let px = col as f32 + 0.5 - half;
            let py = row as f32 + 0.5 - half;
            // Squircle SDF
            let qx = px.abs() - box_b + rad;
            let qy = py.abs() - box_b + rad;
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
            let cov = (0.7 - d).clamp(0.0, 1.0);

            // Inner dynamic island pill cutout/glow centered near upper-middle
            let pill_y = py + s * 0.08;
            let pqx = px.abs() - s * 0.24 + s * 0.09;
            let pqy = pill_y.abs() - s * 0.09 + s * 0.09;
            let dp = pqx.max(0.0).hypot(pqy.max(0.0)) + pqx.max(pqy).min(0.0) - s * 0.09;
            let pill_cov = (0.7 - dp).clamp(0.0, 1.0);

            // Glass rim highlight
            let rim = (1.0 - (d.abs() / (s * 0.07).max(1.0))).clamp(0.0, 1.0);
            let grad_t = ((py + half) / s).clamp(0.0, 1.0);

            let mut r = 14.0 + grad_t * 10.0 + rim * 70.0;
            let mut g = 22.0 + (1.0 - grad_t) * 28.0 + rim * 125.0;
            let mut b = 42.0 + (1.0 - grad_t) * 48.0 + rim * 195.0;

            if pill_cov > 0.0 {
                r = r * (1.0 - pill_cov * 0.85) + 95.0 * pill_cov * 0.85;
                g = g * (1.0 - pill_cov * 0.85) + 185.0 * pill_cov * 0.85;
                b = b * (1.0 - pill_cov * 0.85) + 255.0 * pill_cov * 0.85;
            }

            let a = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
            // BGRA
            out.push(b.round().clamp(0.0, 255.0) as u8);
            out.push(g.round().clamp(0.0, 255.0) as u8);
            out.push(r.round().clamp(0.0, 255.0) as u8);
            out.push(a);
        }
    }
    out.resize(out.len() + and_bytes, 0);
    out
}
