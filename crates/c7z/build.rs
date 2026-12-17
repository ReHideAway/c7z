use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;

include!("src/icon_data.rs");

/// 32x32 RGBA ピクセルデータから Windows 標準の 32-bit BGRA `.ico` バイナリを生成する。
fn encode_ico(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let dib_header_size: u32 = 40;
    let xor_mask_size = (w * h * 4) as u32;
    let and_row_bytes = (w.div_ceil(32)) * 4;
    let and_mask_size = (and_row_bytes * h) as u32;
    let image_bytes = dib_header_size + xor_mask_size + and_mask_size;

    let mut out = Vec::with_capacity(22 + image_bytes as usize);

    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // Type = 1 (ICO)
    out.extend_from_slice(&1u16.to_le_bytes()); // Count = 1

    // ICONDIRENTRY (16 bytes)
    out.push(if width >= 256 { 0 } else { width as u8 });
    out.push(if height >= 256 { 0 } else { height as u8 });
    out.push(0); // ColorCount
    out.push(0); // Reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // BitCount (32-bit BGRA)
    out.extend_from_slice(&image_bytes.to_le_bytes()); // BytesInRes
    out.extend_from_slice(&22u32.to_le_bytes()); // ImageOffset

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&dib_header_size.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&((height * 2) as i32).to_le_bytes()); // Height * 2 (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // BitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // Compression = BI_RGB
    out.extend_from_slice(&xor_mask_size.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes()); // XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // ClrImportant

    // XOR mask (BGRA, bottom-up)
    for y in (0..h).rev() {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let r = rgba[idx];
            let g = rgba[idx + 1];
            let b = rgba[idx + 2];
            let a = rgba[idx + 3];
            out.push(b);
            out.push(g);
            out.push(r);
            out.push(a);
        }
    }

    // AND mask (1 bit per pixel, bottom-up, 1 = transparent)
    for y in (0..h).rev() {
        let mut row = vec![0u8; and_row_bytes];
        for x in 0..w {
            let a = rgba[(y * w + x) * 4 + 3];
            if a == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        out.extend_from_slice(&row);
    }

    out
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=src/icon_data.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is not set"));
        let ico_path = out_dir.join("c7z.ico");
        let rgba = build_icon_rgba();
        let ico_bytes = encode_ico(&rgba, ICON_SIZE, ICON_SIZE);
        let mut f = File::create(&ico_path)?;
        f.write_all(&ico_bytes)?;

        winresource::WindowsResource::new()
            .set_icon_with_id(ico_path.to_str().expect("valid UTF-8 OUT_DIR"), "1")
            .compile()?;
    }

    Ok(())
}
