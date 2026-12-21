use crate::encode::encode_png;
use crate::template::RenderError;

/// A single turn marker pinned on the eval graph (`0` = neutral, `1` = Brilliant, `2` = Blunder).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvalMarker {
    None,
    Brilliant,
    Blunder,
}

/// Renders a crisp Chess.com-style win-% timeline sparkline PNG (`560x140`).
/// `series` contains one `(color_rgba, win_probs_0_to_1)` curve per player, and `markers`
/// pins cyan/red dots along the primary curve (`series[0]`) for `Brilliant` / `Blunder` turns.
pub fn render_eval_graph_png(
    series: &[([u8; 4], Vec<f32>)],
    markers: &[EvalMarker],
) -> Result<Vec<u8>, RenderError> {
    let w = 560usize;
    let h = 140usize;
    let mut rgba = vec![0u8; w * h * 4];

    // Dark slate background (#1E2126) with subtle horizontal grid lines (25%, 50%, 75%).
    for y in 0..h {
        let is_border = y == 0 || y == h - 1;
        for x in 0..w {
            let i = (y * w + x) * 4;
            if is_border || x == 0 || x == w - 1 {
                rgba[i..i + 4].copy_from_slice(&[54, 60, 72, 255]);
            } else {
                rgba[i..i + 4].copy_from_slice(&[30, 33, 38, 255]);
            }
        }
    }

    let pad_x = 14.0f32;
    let pad_y = 14.0f32;
    let plot_w = (w as f32) - pad_x * 2.0;
    let plot_h = (h as f32) - pad_y * 2.0;

    for frac in [0.25f32, 0.5f32, 0.75f32] {
        let gy = (pad_y + (1.0 - frac) * plot_h).round() as usize;
        if gy < h {
            let col = if (frac - 0.5).abs() < 0.01 {
                [80, 88, 102, 255]
            } else {
                [46, 51, 60, 255]
            };
            for x in (pad_x as usize)..(w - pad_x as usize) {
                let i = (gy * w + x) * 4;
                rgba[i..i + 4].copy_from_slice(&col);
            }
        }
    }

    for (color, values) in series {
        if values.is_empty() {
            continue;
        }
        let n = values.len();
        let mut prev: Option<(i32, i32)> = None;
        for (idx, &val) in values.iter().enumerate() {
            let t = if n <= 1 {
                0.5
            } else {
                idx as f32 / (n - 1) as f32
            };
            let px = (pad_x + t * plot_w).round() as i32;
            let py = (pad_y + (1.0 - val.clamp(0.0, 1.0)) * plot_h).round() as i32;
            if let Some((x0, y0)) = prev {
                draw_thick_line(&mut rgba, w, h, x0, y0, px, py, *color);
            }
            prev = Some((px, py));
        }
    }

    // Pin Brilliant (cyan) / Blunder (red) dots along the leading curve if present.
    if let Some((_, lead_vals)) = series.first() {
        let n = lead_vals.len();
        for (idx, &marker) in markers.iter().enumerate() {
            if idx >= n {
                break;
            }
            let dot_col = match marker {
                EvalMarker::None => continue,
                EvalMarker::Brilliant => [38, 198, 218, 255],
                EvalMarker::Blunder => [229, 57, 53, 255],
            };
            let t = if n <= 1 {
                0.5
            } else {
                idx as f32 / (n - 1) as f32
            };
            let px = (pad_x + t * plot_w).round() as i32;
            let py = (pad_y + (1.0 - lead_vals[idx].clamp(0.0, 1.0)) * plot_h).round() as i32;
            draw_dot(&mut rgba, w, h, px, py, 3, dot_col);
        }
    }

    encode_png(w as u32, h as u32, &rgba)
}

#[allow(clippy::too_many_arguments)]
fn draw_thick_line(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        for dy in 0..=1 {
            let py = y + dy;
            if x >= 0 && (x as usize) < w && py >= 0 && (py as usize) < h {
                let i = ((py as usize) * w + (x as usize)) * 4;
                rgba[i..i + 4].copy_from_slice(&color);
            }
        }
    }
}

fn draw_dot(rgba: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, r: i32, color: [u8; 4]) {
    let r2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r2 {
                let px = cx + dx;
                let py = cy + dy;
                if px >= 0 && (px as usize) < w && py >= 0 && (py as usize) < h {
                    let i = ((py as usize) * w + (px as usize)) * 4;
                    rgba[i..i + 4].copy_from_slice(&color);
                }
            }
        }
    }
}
