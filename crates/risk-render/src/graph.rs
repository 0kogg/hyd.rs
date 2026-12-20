use std::f32::consts::TAU;

use risk_core::{default_border_color, default_territory_color, AllianceStatus, Game};

use crate::encode::encode_png;
use crate::template::{blend_src_over, RenderError};

/// Renders the `/alliances graph` PNG matching `ListAlliances.renderGraph`:
/// - `DEFAULT_TERRITORY_COLOR` background
/// - Circle layout of nation nodes (`fill = nation color`, `stroke = DEFAULT_BORDER_COLOR`)
/// - Solid `DEFAULT_BORDER_COLOR` edge for `COMPLETE` alliances
/// - Dashed nation-colored arrow edge for pending `OUTGOING` requests
/// - 256×144 blank fallback when there are no nations.
pub fn render_alliance_graph_png(game: &Game) -> Result<Vec<u8>, RenderError> {
    let bg = default_territory_color().rgba();
    let border = default_border_color().rgba();

    let count = game.nations.len();
    if count == 0 {
        let w = 256u32;
        let h = 144u32;
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in buf.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&bg);
        }
        return encode_png(w, h, &buf);
    }

    let size = 400u32;
    let cx = size as f32 * 0.5;
    let cy = size as f32 * 0.5;
    let layout_r = if count == 1 { 0.0 } else { 140.0 };
    let node_r = 16.0f32;

    let mut buf = vec![0u8; (size as usize) * (size as usize) * 4];
    for px in buf.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&bg);
    }

    let positions: Vec<(f32, f32)> = (0..count)
        .map(|i| {
            let angle = (i as f32) * TAU / (count as f32) - std::f32::consts::FRAC_PI_2;
            (cx + layout_r * angle.cos(), cy + layout_r * angle.sin())
        })
        .collect();

    // Draw edges first so nodes sit cleanly on top.
    for i in 0..count {
        for j in 0..count {
            if i == j {
                continue;
            }
            let a = &game.nations[i];
            let b = &game.nations[j];
            let status = game.alliance_status(&a.identifier.id, &b.identifier.id);
            match status {
                AllianceStatus::Complete => {
                    if i < j {
                        draw_line(
                            &mut buf,
                            size,
                            positions[i],
                            positions[j],
                            border,
                            2.5,
                            false,
                        );
                    }
                }
                AllianceStatus::Outgoing => {
                    let edge_color = game
                        .palette
                        .color_by_id(a.color_id)
                        .map(|c| c.rgba())
                        .unwrap_or(border);
                    let (x0, y0) = positions[i];
                    let (x1, y1) = positions[j];
                    let dx = x1 - x0;
                    let dy = y1 - y0;
                    let dist = (dx * dx + dy * dy).sqrt().max(1.0);
                    let ux = dx / dist;
                    let uy = dy / dist;
                    let tip = (x1 - ux * (node_r + 2.0), y1 - uy * (node_r + 2.0));
                    draw_line(&mut buf, size, (x0, y0), tip, edge_color, 2.5, true);
                    draw_arrowhead(&mut buf, size, tip, (ux, uy), edge_color, 9.0);
                }
                AllianceStatus::Incoming | AllianceStatus::None => {}
            }
        }
    }

    // Draw nodes (filled circle + border stroke).
    for (i, nation) in game.nations.iter().enumerate() {
        let fill = game
            .palette
            .color_by_id(nation.color_id)
            .map(|c| c.rgba())
            .unwrap_or(border);
        let (nx, ny) = positions[i];
        draw_circle(&mut buf, size, nx, ny, node_r, border);
        draw_circle(&mut buf, size, nx, ny, node_r - 2.2, fill);
    }

    encode_png(size, size, &buf)
}

fn put_pixel(buf: &mut [u8], size: u32, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 || color[3] == 0 {
        return;
    }
    let off = ((y as usize) * (size as usize) + (x as usize)) * 4;
    let dst = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
    let out = blend_src_over(color, dst);
    buf[off..off + 4].copy_from_slice(&out);
}

fn draw_circle(buf: &mut [u8], size: u32, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
    let min_x = (cx - radius - 1.5).floor() as i32;
    let max_x = (cx + radius + 1.5).ceil() as i32;
    let min_y = (cy - radius - 1.5).floor() as i32;
    let max_y = (cy + radius + 1.5).ceil() as i32;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius - 0.5 {
                put_pixel(buf, size, x, y, color);
            } else if dist <= radius + 0.5 {
                let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
                let mut c = color;
                c[3] = (c[3] as f32 * cov).round() as u8;
                put_pixel(buf, size, x, y, c);
            }
        }
    }
}

fn draw_line(
    buf: &mut [u8],
    size: u32,
    p0: (f32, f32),
    p1: (f32, f32),
    color: [u8; 4],
    width: f32,
    dashed: bool,
) {
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.5 {
        return;
    }
    let steps = (len * 2.0).ceil() as usize;
    let r = (width * 0.5).max(0.75);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        if dashed && (((t * len) / 8.0) as u32) % 2 == 1 {
            continue;
        }
        let x = p0.0 + dx * t;
        let y = p0.1 + dy * t;
        draw_circle(buf, size, x, y, r, color);
    }
}

fn draw_arrowhead(
    buf: &mut [u8],
    size: u32,
    tip: (f32, f32),
    dir: (f32, f32),
    color: [u8; 4],
    len: f32,
) {
    let (ux, uy) = dir;
    let px = -uy;
    let py = ux;
    let left = (
        tip.0 - ux * len + px * (len * 0.45),
        tip.1 - uy * len + py * (len * 0.45),
    );
    let right = (
        tip.0 - ux * len - px * (len * 0.45),
        tip.1 - uy * len - py * (len * 0.45),
    );
    draw_line(buf, size, tip, left, color, 2.2, false);
    draw_line(buf, size, tip, right, color, 2.2, false);
}
