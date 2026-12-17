pub const ICON_SIZE: u32 = 32;

/// 32x32 の RGBA アイコンピクセルデータを生成する（トレイアイコン・exe アイコン・ウィンドウアイコン共通）。
pub fn build_icon_rgba() -> Vec<u8> {
    const W: usize = ICON_SIZE as usize;
    const H: usize = ICON_SIZE as usize;
    let mut rgba = vec![0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let in_corner = (x < 3 && y < 3)
                || (x >= W - 3 && y < 3)
                || (x < 3 && y >= H - 3)
                || (x >= W - 3 && y >= H - 3);
            if in_corner {
                continue;
            }
            let is_border = x == 0 || x == W - 1 || y == 0 || y == H - 1;
            let (r, g, b, a) = if is_border {
                (0x16, 0x42, 0x5B, 0xFF)
            } else {
                (0x1E, 0x60, 0x91, 0xFF)
            };
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = a;
        }
    }

    // "7Z" のドット描画
    const GLYPH: [&str; 9] = [
        "111110011111",
        "000010000010",
        "000100000100",
        "000100001000",
        "001000010000",
        "001000100000",
        "010000100000",
        "010000100000",
        "010000111111",
    ];
    let ox = 4usize;
    let oy = 7usize;
    for (gy, row) in GLYPH.iter().enumerate() {
        for (gx, ch) in row.bytes().enumerate() {
            if ch != b'1' {
                continue;
            }
            for dy in 0..2 {
                for dx in 0..2 {
                    let px = ox + gx * 2 + dx;
                    let py = oy + gy * 2 + dy;
                    if px < W && py < H {
                        let idx = (py * W + px) * 4;
                        rgba[idx] = 0xFF;
                        rgba[idx + 1] = 0xFF;
                        rgba[idx + 2] = 0xFF;
                        rgba[idx + 3] = 0xFF;
                    }
                }
            }
        }
    }

    rgba
}
