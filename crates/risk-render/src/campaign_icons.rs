use std::collections::HashMap;

use risk_core::{BuildingKind, CampaignState, SettlementTier};

const OUTLINE: [u8; 4] = [24, 24, 24, 240];
const FILL_LIGHT: [u8; 4] = [250, 246, 232, 245];
const FILL_GOLD: [u8; 4] = [245, 194, 66, 245];
const FILL_DAMAGED: [u8; 4] = [140, 130, 125, 220];
const SLASH_RED: [u8; 4] = [215, 58, 58, 255];
const RAIL_CASING: [u8; 4] = [38, 30, 20, 230];
const RAIL_CORE: [u8; 4] = [245, 190, 58, 250];

/// Draws player-built rail connections beneath territory labels and icons.
pub fn draw_campaign_rails(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &CampaignState,
    centroids: &HashMap<String, (i32, i32)>,
) {
    for (a, b) in &state.rails {
        let (Some(&(x0, y0)), Some(&(x1, y1))) = (centroids.get(a), centroids.get(b)) else {
            continue;
        };
        draw_dashed_line(rgba, width, height, x0, y0, x1, y1, 10, 6, 4, RAIL_CASING);
        draw_dashed_line(rgba, width, height, x0, y0, x1, y1, 10, 6, 2, RAIL_CORE);
    }
}

/// Draws crisp flat settlement and building silhouettes at each territory centroid.
pub fn draw_campaign_icons(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &CampaignState,
    centroids: &HashMap<String, (i32, i32)>,
) {
    for (tid, settlement) in &state.settlements {
        let Some(&(cx, cy)) = centroids.get(tid) else {
            continue;
        };
        let mask: &[&str] = match settlement.tier {
            SettlementTier::Town => &[
                "..###..", ".#ooo#.", "#ooooo#", "#o#o#o#", "#ooooo#", ".#####.",
            ],
            SettlementTier::City => &[
                "...###.....",
                "..#ooo#.##.",
                ".##ooo##oo#",
                "#oo#o##ooo#",
                "#ooooooooo#",
                "#o#o#oo#o#o",
                "###########",
            ],
            SettlementTier::Metropolis => &[
                ".....#.....",
                "...#####...",
                ".##ooooo##.",
                "#oo#ggg#oo#",
                "#o#ooooo#o#",
                "#o#o#g#o#o#",
                "#ooooooooo#",
                "###########",
            ],
        };
        blit_bitmap_icon(rgba, width, height, cx, cy + 18, mask, 2, false);
    }

    for (tid, building) in &state.buildings {
        let Some(&(cx, cy)) = centroids.get(tid) else {
            continue;
        };
        let mask: &[&str] = match building.kind {
            BuildingKind::Factory => &[
                "#..#...", "#..#...", "#..###.", "#.##o##", "#ooooo#", "#o#o#o#", "#######",
            ],
            BuildingKind::Fort => &[
                "#.#.#.#", "#######", "#ooooo#", "#o###o#", ".#ooo#.", "..###..",
            ],
            BuildingKind::Airport => &[
                "...#...", "..#o#..", "###o###", ".#ooo#.", "..#o#..", ".##o##.", "..###..",
            ],
            BuildingKind::AntiAir => &[
                ".....##", "....#o#", "...#o#.", ".####..", "#oooo#.", "######.",
            ],
        };
        blit_bitmap_icon(rgba, width, height, cx, cy - 20, mask, 2, building.damaged);
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_bitmap_icon(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    rows: &[&str],
    scale: i32,
    damaged: bool,
) {
    let rows_h = rows.len() as i32;
    let cols_w = rows.first().map(|r| r.len()).unwrap_or(0) as i32;
    let start_x = cx - (cols_w * scale) / 2;
    let start_y = cy - (rows_h * scale) / 2;

    for (ry, row) in rows.iter().enumerate() {
        for (rx, ch) in row.chars().enumerate() {
            let color = match ch {
                '#' => OUTLINE,
                'o' => {
                    if damaged {
                        FILL_DAMAGED
                    } else {
                        FILL_LIGHT
                    }
                }
                'g' => {
                    if damaged {
                        FILL_DAMAGED
                    } else {
                        FILL_GOLD
                    }
                }
                _ => continue,
            };
            for sy in 0..scale {
                for sx in 0..scale {
                    put_px(
                        rgba,
                        w,
                        h,
                        start_x + rx as i32 * scale + sx,
                        start_y + ry as i32 * scale + sy,
                        color,
                    );
                }
            }
        }
    }

    if damaged {
        let diag = (rows_h.min(cols_w) * scale).max(6);
        for d in 0..diag {
            let px = start_x + d;
            let py = start_y + d;
            put_px(rgba, w, h, px, py, SLASH_RED);
            put_px(rgba, w, h, px + 1, py, SLASH_RED);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dashed_line(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    dash: i32,
    gap: i32,
    thickness: i32,
    color: [u8; 4],
) {
    let dx = (x1 - x0) as f32;
    let dy = (y1 - y0) as f32;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 1.0 {
        return;
    }
    let steps = dist.ceil() as i32;
    let period = (dash + gap).max(1);
    let r = (thickness / 2).max(0);
    for i in 0..=steps {
        if (i % period) >= dash {
            continue;
        }
        let t = i as f32 / steps as f32;
        let px = (x0 as f32 + dx * t).round() as i32;
        let py = (y0 as f32 + dy * t).round() as i32;
        for oy in -r..=r {
            for ox in -r..=r {
                put_px(rgba, w, h, px + ox, py + oy, color);
            }
        }
    }
}

fn put_px(rgba: &mut [u8], w: u32, h: u32, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return;
    }
    let off = ((y as usize) * (w as usize) + (x as usize)) * 4;
    let dst = [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]];
    let a = color[3] as f32 / 255.0;
    let inv = 1.0 - a;
    rgba[off] = (color[0] as f32 * a + dst[0] as f32 * inv).round() as u8;
    rgba[off + 1] = (color[1] as f32 * a + dst[1] as f32 * inv).round() as u8;
    rgba[off + 2] = (color[2] as f32 * a + dst[2] as f32 * inv).round() as u8;
    rgba[off + 3] = 255;
}
