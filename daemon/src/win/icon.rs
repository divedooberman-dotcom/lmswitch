//! Tray icons drawn at start-up: no resource compiler, no .ico files to ship.

use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

const N: usize = 32;

fn inside_rounded(x: f32, y: f32) -> bool {
    let (r, lo, hi) = (7.0f32, 1.0f32, N as f32 - 2.0);
    let cx = x.clamp(lo + r, hi - r);
    let cy = y.clamp(lo + r, hi - r);
    let (dx, dy) = (x - cx, y - cy);
    x >= lo && x <= hi && y >= lo && y <= hi && dx * dx + dy * dy <= r * r
}

/// What is drawn on the rounded square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// Two opposed arrows: the layout is neither EN nor RU (or unknown).
    Arrows,
    En,
    Ru,
}

/// 5x7 pixel letters, one string per row (`#` = ink).
fn glyph(c: char) -> [&'static str; 7] {
    match c {
        'E' => ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
        'N' => ["#...#", "##..#", "##..#", "#.#.#", "#..##", "#..##", "#...#"],
        'R' => ["####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#"],
        _ => [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."], // 'U'
    }
}

/// Is pixel (x, y) of the 32x32 icon part of the two-letter badge?
fn letters(text: [char; 2], x: i32, y: i32) -> bool {
    const SX: i32 = 2; // each glyph pixel is 2 wide ...
    const SY: i32 = 3; // ... and 3 tall
    const GAP: i32 = 2;
    let width = 2 * 5 * SX + GAP;
    let (x0, y0) = ((N as i32 - width) / 2, (N as i32 - 7 * SY) / 2);
    let (lx, ly) = (x - x0, y - y0);
    if !(0..width).contains(&lx) || !(0..7 * SY).contains(&ly) {
        return false;
    }
    let cell = 5 * SX + GAP;
    let (which, within) = if lx < 5 * SX { (0, lx) } else if lx >= cell { (1, lx - cell) } else { return false };
    if within >= 5 * SX {
        return false;
    }
    glyph(text[which]).get((ly / SY) as usize).and_then(|row| row.as_bytes().get((within / SX) as usize)) == Some(&b'#')
}

/// A rounded square of `bg` (0xRRGGBB) with the badge on it.
fn pixels(bg: u32, badge: Badge) -> Vec<u8> {
    let mut out = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut rgb = None;
            if inside_rounded(fx, fy) {
                rgb = Some(bg);
                let (xi, yi) = (x as i32, y as i32);
                // arrow 1 → : shaft y 9..=11, head at the right
                let a1 = ((7..=21).contains(&xi) && (9..=11).contains(&yi))
                    || ((19..=25).contains(&xi) && (yi - 10).abs() <= 25 - xi);
                // arrow 2 ← : shaft y 20..=22, head at the left
                let a2 = ((10..=24).contains(&xi) && (20..=22).contains(&yi))
                    || ((6..=12).contains(&xi) && (yi - 21).abs() <= xi - 6);
                let ink = match badge {
                    Badge::Arrows => a1 || a2,
                    Badge::En => letters(['E', 'N'], xi, yi),
                    Badge::Ru => letters(['R', 'U'], xi, yi),
                };
                if ink {
                    rgb = Some(0xFFFFFF);
                }
            }
            if let Some(c) = rgb {
                let i = (y * N + x) * 4;
                out[i] = (c & 0xFF) as u8; // B
                out[i + 1] = ((c >> 8) & 0xFF) as u8; // G
                out[i + 2] = ((c >> 16) & 0xFF) as u8; // R
                out[i + 3] = 0xFF; // A
            }
        }
    }
    out
}

pub fn make(bg: u32, badge: Badge) -> Option<HICON> {
    let color = pixels(bg, badge);
    let mask = [0u8; N * N / 8];
    unsafe {
        let hbm_color = CreateBitmap(N as i32, N as i32, 1, 32, Some(color.as_ptr().cast()));
        let hbm_mask = CreateBitmap(N as i32, N as i32, 1, 1, Some(mask.as_ptr().cast()));
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: hbm_mask, hbmColor: hbm_color };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink(badge: Badge) -> usize {
        let px = pixels(0x2D6FD6, badge);
        px.chunks_exact(4).filter(|p| p[0] == 0xFF && p[1] == 0xFF && p[2] == 0xFF && p[3] == 0xFF).count()
    }

    #[test]
    fn every_badge_draws_something_and_they_differ() {
        let (a, e, r) = (ink(Badge::Arrows), ink(Badge::En), ink(Badge::Ru));
        assert!(a > 50 && e > 50 && r > 50, "arrows {a}, EN {e}, RU {r}");
        assert_ne!(pixels(0x2D6FD6, Badge::En), pixels(0x2D6FD6, Badge::Ru));
    }

    #[test]
    fn letters_stay_inside_the_rounded_square() {
        for badge in [Badge::En, Badge::Ru] {
            let px = pixels(0x808080, badge);
            for (i, p) in px.chunks_exact(4).enumerate() {
                if p[0] == 0xFF && p[1] == 0xFF && p[2] == 0xFF {
                    let (x, y) = ((i % N) as f32 + 0.5, (i / N) as f32 + 0.5);
                    assert!(inside_rounded(x, y), "ink outside the square at ({x}, {y})");
                }
            }
        }
    }
}
