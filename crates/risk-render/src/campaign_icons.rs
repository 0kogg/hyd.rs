use std::collections::HashMap;

use risk_core::{BuildingKind, CampaignState, SettlementTier};

const BADGE_BG: [u8; 4] = [20, 22, 26, 230];
const BADGE_RING: [u8; 4] = [245, 240, 225, 245];
const BADGE_BG_DMG: [u8; 4] = [54, 24, 24, 235];
const BADGE_RING_DMG: [u8; 4] = [235, 75, 75, 255];

const FILL_TOWN: [u8; 4] = [248, 244, 228, 255];
const FILL_CITY: [u8; 4] = [255, 222, 118, 255];
const FILL_METRO: [u8; 4] = [255, 196, 48, 255];
const FILL_FACTORY: [u8; 4] = [250, 168, 48, 255];
const FILL_FORT: [u8; 4] = [118, 178, 245, 255];
const FILL_AIRPORT: [u8; 4] = [84, 226, 220, 255];
const FILL_AA: [u8; 4] = [246, 108, 108, 255];
const FILL_COMMAND: [u8; 4] = [248, 86, 86, 255];
const FILL_REPAIR: [u8; 4] = [68, 224, 152, 255];
const FILL_RESEARCH: [u8; 4] = [174, 138, 255, 255];
const FILL_SILO: [u8; 4] = [255, 212, 42, 255];
const FILL_AMMO: [u8; 4] = [235, 148, 86, 255];
const FILL_SPY: [u8; 4] = [108, 224, 248, 255];
const RING_SPY_SHADOW: [u8; 4] = [108, 224, 248, 255];
const RING_SILO: [u8; 4] = [255, 198, 36, 255];
const FILL_DAMAGED: [u8; 4] = [165, 150, 145, 235];
const SLASH_RED: [u8; 4] = [235, 58, 58, 255];

const RAIL_CASING: [u8; 4] = [32, 24, 16, 240];
const RAIL_CORE: [u8; 4] = [250, 194, 52, 255];

/// Draws bold player-built rail lines beneath territory labels and icons, skipping pixels inside
/// the padded label mask so rails never obscure territory IDs.
pub fn draw_campaign_rails(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &CampaignState,
    centroids: &HashMap<String, (i32, i32)>,
) {
    draw_campaign_rails_masked(rgba, width, height, state, centroids, None);
}

pub fn draw_campaign_rails_masked(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &CampaignState,
    centroids: &HashMap<String, (i32, i32)>,
    text_mask: Option<&[bool]>,
) {
    for (a, b) in &state.rails {
        let (Some(&(x0, y0)), Some(&(x1, y1))) = (centroids.get(a), centroids.get(b)) else {
            continue;
        };
        draw_dashed_line(
            rgba,
            width,
            height,
            x0,
            y0,
            x1,
            y1,
            16,
            8,
            7,
            RAIL_CASING,
            text_mask,
        );
        draw_dashed_line(
            rgba, width, height, x0, y0, x1, y1, 16, 8, 3, RAIL_CORE, text_mask,
        );
    }
}

/// Draws bold, high-contrast badged settlement and building silhouettes strictly inside each
/// territory, avoiding both the territory's own label and neighboring labels (e.g. `1F` vs `9D`).
pub fn draw_campaign_icons(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &CampaignState,
    template: &crate::template::MapRenderTemplate,
) {
    let mut placed: HashMap<&str, Vec<(i32, i32, i32)>> = HashMap::new();
    for (tid, settlement) in &state.settlements {
        if !template.has_territory(tid) {
            continue;
        }
        let avoid = placed.get(tid.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let (cx, cy, radius) = template.find_icon_anchor(tid, true, 13, avoid);
        placed
            .entry(tid.as_str())
            .or_default()
            .push((cx, cy, radius));
        let scale = if radius <= 10 { 2 } else { 3 };
        let (mask, fill): (&[&str], [u8; 4]) = match settlement.tier {
            SettlementTier::Town => (&["..o..", ".ooo.", "ooooo", "o.o.o", "ooooo"], FILL_TOWN),
            SettlementTier::City => (
                &["..oo...", "..oo.oo", "o.oo.oo", "o.o..oo", "ooooooo"],
                FILL_CITY,
            ),
            SettlementTier::Metropolis => (
                &[
                    "...o...", ".o.o.o.", ".ooooo.", "oo.o.oo", "oo...oo", "ooooooo",
                ],
                FILL_METRO,
            ),
        };
        blit_badge_icon(
            rgba, width, height, cx, cy, mask, fill, scale, radius, false,
        );
    }

    for (tid, building) in &state.buildings {
        if !template.has_territory(tid) {
            continue;
        }
        let avoid = placed.get(tid.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let (cx, cy, radius) = template.find_icon_anchor(tid, false, 13, avoid);
        placed
            .entry(tid.as_str())
            .or_default()
            .push((cx, cy, radius));
        let scale = if radius <= 10 { 2 } else { 3 };
        let (mask, fill): (&[&str], [u8; 4]) = match building.kind {
            BuildingKind::Factory => (
                &["o...o", "o...o", "o.ooo", "ooooo", "o.o.o", "ooooo"],
                FILL_FACTORY,
            ),
            BuildingKind::Fort => (
                &["o.o.o", "ooooo", "ooooo", "oo.oo", ".ooo.", "..o.."],
                FILL_FORT,
            ),
            BuildingKind::Airport => (
                &["..o..", "..o..", "ooooo", "..o..", "..o..", ".ooo."],
                FILL_AIRPORT,
            ),
            BuildingKind::AntiAir => (&["...oo", "..oo.", ".oo..", ".ooo.", "ooooo"], FILL_AA),
            BuildingKind::CommandPost => {
                (&["..o..", ".ooo.", "oo.oo", ".o.o.", "o...o"], FILL_COMMAND)
            }
            BuildingKind::RepairDepot => {
                (&["..o..", "..o..", "ooooo", "..o..", "..o.."], FILL_REPAIR)
            }
            BuildingKind::ResearchCenter if building.level >= 3 => (
                &[
                    ".oo.oo.", "oo...oo", "...o...", "..ooo..", ".oo.oo.", "o..o..o",
                ],
                FILL_SILO,
            ),
            BuildingKind::ResearchCenter => (
                &[".ooo.", "..o..", "..o..", ".ooo.", "ooooo"],
                FILL_RESEARCH,
            ),
            BuildingKind::AmmoCamp => (&["o.o.o", "o.o.o", "ooooo", "ooooo", "o...o"], FILL_AMMO),
            BuildingKind::SpyCenter => (
                &["..ooo..", ".o...o.", "o..o..o", ".o...o.", "..ooo.."],
                FILL_SPY,
            ),
        };
        let ring = if building.kind == BuildingKind::ResearchCenter
            && building.level >= 3
            && !building.damaged
        {
            RING_SILO
        } else if building.kind == BuildingKind::SpyCenter
            && building.level >= 3
            && !building.damaged
        {
            RING_SPY_SHADOW
        } else {
            BADGE_RING
        };
        blit_badge_icon_with_ring(
            rgba,
            width,
            height,
            cx,
            cy,
            mask,
            fill,
            scale,
            radius,
            building.damaged,
            ring,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_badge_icon(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    rows: &[&str],
    fill: [u8; 4],
    scale: i32,
    radius: i32,
    damaged: bool,
) {
    blit_badge_icon_with_ring(
        rgba, w, h, cx, cy, rows, fill, scale, radius, damaged, BADGE_RING,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_badge_icon_with_ring(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    rows: &[&str],
    fill: [u8; 4],
    scale: i32,
    radius: i32,
    damaged: bool,
    ring_override: [u8; 4],
) {
    let bg = if damaged { BADGE_BG_DMG } else { BADGE_BG };
    let ring = if damaged {
        BADGE_RING_DMG
    } else {
        ring_override
    };
    let fg = if damaged { FILL_DAMAGED } else { fill };

    // Crisp circular badge backing with ring so icons pop over every map color.
    let r2 = radius * radius;
    let inner_r2 = (radius - 2) * (radius - 2);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let d2 = dx * dx + dy * dy;
            if d2 <= r2 {
                let c = if d2 >= inner_r2 { ring } else { bg };
                put_px(rgba, w, h, cx + dx, cy + dy, c);
            }
        }
    }

    let rows_h = rows.len() as i32;
    let cols_w = rows.first().map(|r| r.len()).unwrap_or(0) as i32;
    let start_x = cx - (cols_w * scale) / 2;
    let start_y = cy - (rows_h * scale) / 2;

    for (ry, row) in rows.iter().enumerate() {
        for (rx, ch) in row.chars().enumerate() {
            if ch != 'o' {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    put_px(
                        rgba,
                        w,
                        h,
                        start_x + rx as i32 * scale + sx,
                        start_y + ry as i32 * scale + sy,
                        fg,
                    );
                }
            }
        }
    }

    if damaged {
        let span = radius - 3;
        for d in -span..=span {
            for t in -1..=1 {
                put_px(rgba, w, h, cx + d + t, cy + d, SLASH_RED);
            }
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
    text_mask: Option<&[bool]>,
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
                let tx = px + ox;
                let ty = py + oy;
                if let Some(mask) = text_mask {
                    if tx >= 0
                        && ty >= 0
                        && tx < w as i32
                        && ty < h as i32
                        && mask[ty as usize * w as usize + tx as usize]
                    {
                        continue;
                    }
                }
                put_px(rgba, w, h, tx, ty, color);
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
