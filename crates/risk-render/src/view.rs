use std::collections::HashMap;

use risk_core::{LegacyNation, LegacyPalette, LegacyPlayer};
use risk_map::{HorizontalAlignment, RkmMetadata, VerticalAlignment};

use crate::typography::{blit_rgba, RasterizedLabel, TypographyEngine};

const EDGE_MARGIN: i32 = 10;
const BORDER_THICKNESS: i32 = 3;
const COLOR_ITEM_WIDTH: i32 = 92;
const NAME_EDGE_MARGIN: i32 = 4;
const NAME_ITEM_WIDTH: i32 = 194;
const ITEM_HEIGHT: i32 = 28;
const DIVIDER_WIDTH: i32 = 2;
const TITLE_HEIGHT: i32 = 32;
const TRANSPARENT_BLACK: [u8; 4] = [0, 0, 0, 175];

/// Renders the standalone palette swatch panel (`PaletteUtil.renderPaletteDisplay`).
pub fn render_palette_display(
    palette: &LegacyPalette,
    typo: &mut TypographyEngine,
) -> (u32, u32, Vec<u8>) {
    let w = (COLOR_ITEM_WIDTH + 2 * BORDER_THICKNESS) as u32;
    let h = (BORDER_THICKNESS
        + (ITEM_HEIGHT + BORDER_THICKNESS) * palette.sorted_color_set.len() as i32)
        as u32;
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    let border = palette.border_color.rgba();
    let default_text = palette.text_color.rgba();

    draw_panel_border(&mut buf, w, h, border, BORDER_THICKNESS);
    round_corners(&mut buf, w, h);

    // Prefer Arial (Windows/macOS), then metrically identical Liberation Sans (Linux),
    // then bundled Noto Sans so cross-platform rendering stays consistent.
    let color_font_family = if typo.has_family("Arial") {
        "Arial"
    } else if typo.has_family("Liberation Sans") {
        "Liberation Sans"
    } else if typo.has_family("DejaVu Sans") {
        "DejaVu Sans"
    } else {
        "Noto Sans"
    };

    for color in &palette.sorted_color_set {
        let i = color.order.max(0);
        let x1 = BORDER_THICKNESS;
        let y1 = BORDER_THICKNESS + i * (ITEM_HEIGHT + BORDER_THICKNESS);
        let x2 = x1 + COLOR_ITEM_WIDTH - 1;
        let y2 = y1 + ITEM_HEIGHT - 1;

        fill_rect(
            &mut buf,
            w,
            h,
            x1,
            y1,
            COLOR_ITEM_WIDTH,
            ITEM_HEIGHT,
            color.rgba(),
        );
        fill_rect(
            &mut buf,
            w,
            h,
            x1,
            y2 + 1,
            COLOR_ITEM_WIDTH,
            BORDER_THICKNESS,
            border,
        );

        typo.paint_text_in_bounds_styled(
            &mut buf,
            w,
            h,
            &color.name.to_uppercase(),
            color_font_family,
            false,
            default_text,
            x1,
            y1,
            x2,
            y2,
            false,
            true,
            12.0,
            15.0,
            true,
        );
    }

    (w, h, buf)
}

/// Renders the dynamic game UI (color list, player name list, optional map title) onto `map_rgba`.
#[allow(clippy::too_many_arguments)]
pub fn draw_dynamic_game_ui(
    map_rgba: &mut [u8],
    map_w: u32,
    map_h: u32,
    metadata: &RkmMetadata,
    palette: &LegacyPalette,
    map_title: &str,
    players: &[LegacyPlayer],
    nations: &[LegacyNation],
    typo: &mut TypographyEngine,
) {
    let (color_w, list_h, color_buf) = render_palette_display(palette, typo);
    let color_label = RasterizedLabel {
        width: color_w,
        height: list_h,
        rgba: color_buf,
    };

    let name_w = (NAME_ITEM_WIDTH + 2 * BORDER_THICKNESS) as u32;
    let mut name_buf = vec![0u8; (name_w as usize) * (list_h as usize) * 4];
    let border = palette.border_color.rgba();
    draw_panel_border(&mut name_buf, name_w, list_h, border, BORDER_THICKNESS);
    round_corners(&mut name_buf, name_w, list_h);
    fill_rect(
        &mut name_buf,
        name_w,
        list_h,
        BORDER_THICKNESS,
        BORDER_THICKNESS,
        NAME_ITEM_WIDTH,
        list_h as i32 - 2 * BORDER_THICKNESS,
        TRANSPARENT_BLACK,
    );

    let right_align_names = matches!(metadata.alignment.horizontal, HorizontalAlignment::Right);
    let players_by_id: HashMap<&str, &LegacyPlayer> = players
        .iter()
        .map(|p| (p.identifier.id.as_str(), p))
        .collect();

    for nation in nations {
        let Some(color) = palette.color_by_id(nation.color_id) else {
            continue;
        };
        let player_name = players_by_id
            .get(nation.leader_identifier.id.as_str())
            .map(|p| p.name.as_str())
            .unwrap_or("[Unknown]");

        let x1 = NAME_EDGE_MARGIN + BORDER_THICKNESS;
        let y1 = BORDER_THICKNESS + color.order.max(0) * (ITEM_HEIGHT + BORDER_THICKNESS);
        let x2 = x1 + NAME_ITEM_WIDTH - 1 - NAME_EDGE_MARGIN * 2;
        let y2 = y1 + ITEM_HEIGHT - 1;

        typo.paint_text_in_bounds(
            &mut name_buf,
            name_w,
            list_h,
            player_name,
            "Open Sans",
            false,
            color.rgba(),
            x1,
            y1,
            x2,
            y2,
            right_align_names,
            false,
            14.0,
            26.0,
        );
    }

    let name_label = RasterizedLabel {
        width: name_w,
        height: list_h,
        rgba: name_buf,
    };

    let title_h = if metadata.autogen_title {
        TITLE_HEIGHT
    } else {
        0
    };
    let combined_w = color_w as i32 + DIVIDER_WIDTH + name_w as i32;
    let combined_h = list_h as i32 + title_h;

    let map_x = match metadata.alignment.horizontal {
        HorizontalAlignment::Left => EDGE_MARGIN,
        HorizontalAlignment::Center => (map_w as i32) / 2 - combined_w / 2,
        HorizontalAlignment::Right => (map_w as i32) - combined_w - EDGE_MARGIN,
    };
    let map_y = match metadata.alignment.vertical {
        VerticalAlignment::Top => EDGE_MARGIN,
        VerticalAlignment::Middle => (map_h as i32) / 2 - combined_h / 2,
        VerticalAlignment::Bottom => (map_h as i32) - combined_h - EDGE_MARGIN,
    };

    if metadata.autogen_title {
        let title_text = format!("\u{2014} {map_title} \u{2014}");
        typo.paint_text_in_bounds(
            map_rgba,
            map_w,
            map_h,
            &title_text,
            "Spectral",
            false,
            palette.text_color.rgba(),
            map_x,
            map_y,
            map_x + combined_w - 1,
            map_y + title_h - 1,
            false,
            true,
            14.0,
            26.0,
        );
    }

    match metadata.alignment.horizontal {
        HorizontalAlignment::Left | HorizontalAlignment::Center => {
            blit_rgba(map_rgba, map_w, map_h, &color_label, map_x, map_y + title_h);
            blit_rgba(
                map_rgba,
                map_w,
                map_h,
                &name_label,
                map_x + color_w as i32 + DIVIDER_WIDTH,
                map_y + title_h,
            );
        }
        HorizontalAlignment::Right => {
            blit_rgba(map_rgba, map_w, map_h, &name_label, map_x, map_y + title_h);
            blit_rgba(
                map_rgba,
                map_w,
                map_h,
                &color_label,
                map_x + name_w as i32 + DIVIDER_WIDTH,
                map_y + title_h,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, rgba: [u8; 4]) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + rw).clamp(0, w as i32) as u32;
    let y1 = (y + rh).clamp(0, h as i32) as u32;
    for py in y0..y1 {
        let row = (py as usize) * (w as usize) * 4;
        for px in x0..x1 {
            let off = row + (px as usize) * 4;
            buf[off..off + 4].copy_from_slice(&rgba);
        }
    }
}

fn draw_panel_border(buf: &mut [u8], w: u32, h: u32, rgba: [u8; 4], t: i32) {
    fill_rect(buf, w, h, 0, 0, w as i32, t, rgba);
    fill_rect(buf, w, h, 0, h as i32 - t, w as i32, t, rgba);
    fill_rect(buf, w, h, 0, 0, t, h as i32, rgba);
    fill_rect(buf, w, h, w as i32 - t, 0, t, h as i32, rgba);
}

fn round_corners(buf: &mut [u8], w: u32, h: u32) {
    if w < 2 || h < 2 {
        return;
    }
    let coords = [
        (0, 0),
        (1, 0),
        (0, 1),
        (0, h - 1),
        (1, h - 1),
        (0, h - 2),
        (w - 1, 0),
        (w - 2, 0),
        (w - 1, 1),
        (w - 1, h - 1),
        (w - 2, h - 1),
        (w - 1, h - 2),
    ];
    for (x, y) in coords {
        let off = ((y as usize) * (w as usize) + (x as usize)) * 4;
        buf[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
    }
}
