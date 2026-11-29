//! Windows resources (icon + version info) for SharD.exe, and a placeholder
//! frontend when `frontend/dist` hasn't been built (tests, CI).

use std::io::Write;
use std::path::PathBuf;

fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32 / 32.0;
    let pts: [(f32, f32); 6] = [(19.5, 6.0), (9.0, 15.0), (16.0, 15.0), (12.5, 26.0), (23.0, 17.0), (16.0, 17.0)];
    let poly: Vec<(f32, f32)> = pts.iter().map(|(x, y)| (x * s, y * s)).collect();
    let r = 8.0 * s;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let max = size as f32 - 1.0;
            let (cx, cy) = (fx.clamp(r, max - r), fy.clamp(r, max - r));
            if (fx - cx).powi(2) + (fy - cy).powi(2) > r * r {
                continue;
            }
            let mut inside = false;
            let n = poly.len();
            for i in 0..n {
                let (xi, yi) = poly[i];
                let (xj, yj) = poly[(i + n - 1) % n];
                if (yi > fy) != (yj > fy) && fx < (xj - xi) * (fy - yi) / (yj - yi) + xi {
                    inside = !inside;
                }
            }
            let px = if inside { [255, 255, 255, 255] } else { [10, 108, 100, 255] };
            let i = ((y * size + x) * 4) as usize;
            out[i..i + 4].copy_from_slice(&px);
        }
    }
    out
}

/// A .ico with 16..256 px images as 32-bit BMPs.
fn ico() -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let mut images = Vec::new();
    for &sz in &sizes {
        let rgba = icon_rgba(sz);
        let mut bmp = Vec::new();
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(sz as i32).to_le_bytes());
        bmp.extend_from_slice(&((sz * 2) as i32).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 24]);
        for y in (0..sz).rev() {
            for x in 0..sz {
                let i = ((y * sz + x) * 4) as usize;
                bmp.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
            }
        }
        let mask_row = ((sz + 31) / 32) * 4;
        bmp.extend(std::iter::repeat(0u8).take((mask_row * sz) as usize));
        images.push((sz, bmp));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (sz, bmp) in &images {
        let b = if *sz >= 256 { 0 } else { *sz as u8 };
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += bmp.len() as u32;
    }
    for (_, bmp) in images {
        out.extend_from_slice(&bmp);
    }
    out
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest.join("..").join("frontend").join("dist");
    if !dist.join("index.html").is_file() {
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<!doctype html><title>SharD</title><p>Build the frontend first (npm run build).</p>").unwrap();
    }
    println!("cargo:rerun-if-changed=../frontend/dist");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("shard.ico"), ico()).unwrap();
    let v: Vec<u32> = env!("CARGO_PKG_VERSION").split('.').map(|x| x.parse().unwrap_or(0)).collect();
    let ver = format!("{},{},{},0", v[0], v[1], v[2]);
    let sver = format!("{}.{}.{}.0", v[0], v[1], v[2]);
    let ico_path = out.join("shard.ico").to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let rc = format!(
        r#"1 ICON "{ico_path}"
1 VERSIONINFO
FILEVERSION {ver}
PRODUCTVERSION {ver}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "SharD"
      VALUE "FileDescription", "SharD"
      VALUE "FileVersion", "{sver}"
      VALUE "InternalName", "SharD"
      VALUE "OriginalFilename", "SharD.exe"
      VALUE "ProductName", "SharD"
      VALUE "ProductVersion", "{sver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let rc_path = out.join("shard.rc");
    std::fs::File::create(&rc_path).unwrap().write_all(rc.as_bytes()).unwrap();
    embed_resource::compile(&rc_path, embed_resource::NONE).manifest_optional().unwrap();
}
