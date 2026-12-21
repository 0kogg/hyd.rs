use std::collections::HashMap;
use std::io::Cursor;

use image::RgbaImage;
use risk_map::RkmMap;
use thiserror::Error;

const COORD_BITS: u64 = 21;
const MAX_COORD: u32 = (1 << COORD_BITS) - 1;
const COORD_MASK: u64 = (1 << COORD_BITS) - 1;

const CAPITAL_DARKEN_FACTOR: f32 = 0.75;
const CAPITAL_BRIGHTEN_FACTOR: f32 = 1.5;
const DARK_BRIGHTNESS_THRESHOLD: i32 = 130;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("image decode/encode error: {0}")]
    Image(#[from] image::ImageError),
    #[error("PNG encode error: {0}")]
    Png(#[from] png::EncodingError),
    #[error("missing map metadata for '{0}'")]
    MissingMetadata(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image dimensions {0}x{1} exceed safe limits")]
    DimensionsTooLarge(u32, u32),
}

#[derive(Clone, Debug)]
struct ComponentSpans {
    base_rgba: [u8; 4],
    spans: Vec<u64>,
}

#[derive(Clone, Debug)]
struct TextPixel {
    index: usize,
    rgba: [u8; 4],
}

/// Pre-unpacked capital mask matching `MapRenderTemplate.CapitalMask`.
#[derive(Clone, Debug)]
pub struct CapitalMask {
    pub width: u32,
    pub height: u32,
    opaque: Vec<bool>,
}

impl CapitalMask {
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, RenderError> {
        let img = image::load_from_memory(bytes)?.into_rgba8();
        Ok(Self::from_rgba(&img))
    }

    pub fn from_rgba(img: &RgbaImage) -> Self {
        let width = img.width();
        let height = img.height();
        let raw = img.as_raw();
        let pixel_count = (width as usize) * (height as usize);
        let mut opaque = Vec::with_capacity(pixel_count);
        for chunk in raw.as_chunks::<4>().0 {
            opaque.push(chunk[3] != 0 || chunk[0] != 0 || chunk[1] != 0 || chunk[2] != 0);
        }
        Self {
            width,
            height,
            opaque,
        }
    }

    pub fn covers(&self, map_width: u32, map_height: u32) -> bool {
        self.width >= map_width && self.height >= map_height
    }
}

/// Matches `MapRenderTemplate.adjustCapitalBrightnessArgb`.
pub fn adjust_capital_brightness_rgba(rgba: [u8; 4]) -> [u8; 4] {
    let r = rgba[0] as f64;
    let g = rgba[1] as f64;
    let b = rgba[2] as f64;
    let brightness = (r * r * 0.241 + g * g * 0.691 + b * b * 0.068).sqrt() as i32;
    let factor = if brightness <= DARK_BRIGHTNESS_THRESHOLD {
        CAPITAL_BRIGHTEN_FACTOR
    } else {
        CAPITAL_DARKEN_FACTOR
    };
    let ar = (rgba[0] as f32 * factor).round().min(255.0) as u8;
    let ag = (rgba[1] as f32 * factor).round().min(255.0) as u8;
    let ab = (rgba[2] as f32 * factor).round().min(255.0) as u8;
    [ar, ag, ab, rgba[3]]
}

/// Immutable precomputed render template for a single `.rkm` map.
///
/// Stores the base RGBA buffer, sparse precomputed text-layer overlay pixels, and
/// scanline-packed horizontal spans for every territory component.
#[derive(Clone, Debug)]
pub struct MapRenderTemplate {
    pub codename: String,
    pub width: u32,
    pub height: u32,
    base_rgba: Vec<u8>,
    text_pixels: Vec<TextPixel>,
    text_has_translucent: bool,
    territories: HashMap<String, Vec<ComponentSpans>>,
    cached_centroids: HashMap<String, (i32, i32)>,
    cached_text_mask_4: Vec<bool>,
    pub estimated_bytes: usize,
}

impl MapRenderTemplate {
    pub fn build(map: &RkmMap) -> Result<Self, RenderError> {
        let base_img = image::load_from_memory(&map.base_layer_png)?.into_rgba8();
        let width = base_img.width();
        let height = base_img.height();
        if width == 0 || height == 0 || width > MAX_COORD || height > MAX_COORD {
            return Err(RenderError::DimensionsTooLarge(width, height));
        }

        let base_rgba = base_img.into_raw();
        let (text_pixels, text_has_translucent) = match &map.text_layer_png {
            Some(png_bytes) => {
                let text_img = image::load_from_memory(png_bytes)?.into_rgba8();
                extract_text_overlay(&text_img, width, height)
            }
            None => (Vec::new(), false),
        };

        let mut builder = SpanBuilder::new(width, height, &base_rgba);
        let mut territories = HashMap::with_capacity(map.vertices.len());
        let mut span_bytes = 0usize;
        let mut mark: u32 = 0;

        for (t_idx, territory) in map.vertices.iter().enumerate() {
            mark += 1;
            let mut components = Vec::with_capacity(territory.nuclei.len());
            for nucleus in &territory.nuclei {
                if nucleus.x >= width || nucleus.y >= height {
                    continue;
                }
                if let Some(comp) = builder.collect_component(nucleus.x, nucleus.y, t_idx, mark) {
                    span_bytes += comp.spans.len() * std::mem::size_of::<u64>();
                    components.push(comp);
                }
            }
            territories.insert(territory.id.clone(), components);
        }

        let cached_centroids = compute_territory_centroids(&territories);
        let cached_text_mask_4 = build_padded_text_mask(width, height, &text_pixels, 4);
        let estimated_bytes = base_rgba.len()
            + text_pixels.len() * std::mem::size_of::<TextPixel>()
            + span_bytes
            + cached_text_mask_4.len();

        Ok(Self {
            codename: map.codename.clone(),
            width,
            height,
            base_rgba,
            text_pixels,
            text_has_translucent,
            territories,
            cached_centroids,
            cached_text_mask_4,
            estimated_bytes,
        })
    }

    pub fn new_base_buffer(&self) -> Vec<u8> {
        self.base_rgba.clone()
    }

    pub fn copy_base_into(&self, dst: &mut Vec<u8>) {
        dst.clear();
        dst.extend_from_slice(&self.base_rgba);
    }

    pub fn has_territory(&self, id: &str) -> bool {
        self.territories.contains_key(id)
    }

    /// Returns precomputed integer pixel centroids `(x, y)` for every territory in this template.
    pub fn territory_centroids(&self) -> &HashMap<String, (i32, i32)> {
        &self.cached_centroids
    }

    /// Returns the precomputed 4px-padded text label mask for rail routing and badge placement.
    pub fn cached_text_mask(&self) -> &[bool] {
        &self.cached_text_mask_4
    }

    /// Finds an icon anchor `(x, y, radius)` strictly inside territory `id` that avoids covering
    /// the territory's own label, neighboring labels (e.g. `1F` -> `9D`), and already-placed badges.
    pub fn find_icon_anchor(
        &self,
        id: &str,
        prefer_below: bool,
        base_radius: i32,
        avoid: &[(i32, i32, i32)],
    ) -> (i32, i32, i32) {
        let Some(comps) = self.territories.get(id) else {
            return (0, 0, base_radius);
        };
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        let mut sx = 0u64;
        let mut sy = 0u64;
        let mut count = 0u64;

        for comp in comps {
            for &span in &comp.spans {
                let y = unpack_y(span);
                let x0 = unpack_x_start(span);
                let len = unpack_len(span);
                if len == 0 {
                    continue;
                }
                let x1 = x0 + len - 1;
                min_x = min_x.min(x0);
                max_x = max_x.max(x1);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                sx += (x0 as u64 + len as u64 / 2) * len as u64;
                sy += y as u64 * len as u64;
                count += len as u64;
            }
        }
        let (Some(cx_u), Some(cy_u)) = (sx.checked_div(count), sy.checked_div(count)) else {
            return (0, 0, base_radius);
        };
        let cx = cx_u as i32;
        let cy = cy_u as i32;

        // Build compact local ownership + text-pixel masks inside the territory bounding box.
        let bw = (max_x - min_x + 1) as usize;
        let bh = (max_y - min_y + 1) as usize;
        if bw == 0 || bh == 0 || bw * bh > 2_000_000 {
            let dy = if prefer_below { 24 } else { -24 };
            return (cx, cy + dy, base_radius);
        }
        let mut inside = vec![false; bw * bh];
        for comp in comps {
            for &span in &comp.spans {
                let y = (unpack_y(span) - min_y) as usize;
                let x0 = (unpack_x_start(span) - min_x) as usize;
                let len = unpack_len(span) as usize;
                let row = y * bw;
                for cell in &mut inside[row + x0..row + x0 + len] {
                    *cell = true;
                }
            }
        }
        let w_u = self.width as usize;
        let h_u = self.height as usize;

        let pref_x = cx;
        let pref_y = cy + if prefer_below { 24 } else { -24 };

        let score_at = |gx: i32, gy: i32, r: i32| -> (f32, f32) {
            let mut total = 0u32;
            let mut in_cnt = 0u32;
            let mut text_cnt = 0u32;
            let r2 = r * r;
            // Sample every 2px for speed while remaining accurate at radius 10..14.
            let mut dy = -r;
            while dy <= r {
                let mut dx = -r;
                while dx <= r {
                    if dx * dx + dy * dy <= r2 {
                        total += 1;
                        let px = gx + dx;
                        let py = gy + dy;
                        let lx = px - min_x as i32;
                        let ly = py - min_y as i32;
                        if lx >= 0
                            && ly >= 0
                            && (lx as usize) < bw
                            && (ly as usize) < bh
                            && inside[(ly as usize) * bw + (lx as usize)]
                        {
                            in_cnt += 1;
                        }
                        if px >= 0
                            && py >= 0
                            && (px as usize) < w_u
                            && (py as usize) < h_u
                            && self.cached_text_mask_4[(py as usize) * w_u + (px as usize)]
                        {
                            text_cnt += 1;
                        }
                    }
                    dx += 2;
                }
                dy += 2;
            }
            let frac_in = if total == 0 {
                0.0
            } else {
                in_cnt as f32 / total as f32
            };
            let frac_text = if total == 0 {
                0.0
            } else {
                text_cnt as f32 / total as f32
            };
            let dist = (((gx - pref_x).pow(2) + (gy - pref_y).pow(2)) as f32).sqrt();
            let mut overlap_penalty = 0.0f32;
            for &(ax, ay, ar) in avoid {
                let min_d = (r + ar + 4) as f32;
                let d = (((gx - ax).pow(2) + (gy - ay).pow(2)) as f32).sqrt();
                if d < min_d {
                    overlap_penalty += (min_d - d) * 18.0 + 140.0;
                }
            }
            // Heavily prioritize staying 100% inside the territory, off text labels, and off other badges.
            let score = frac_in * 100.0 - frac_text * 260.0 - overlap_penalty - dist * 0.10;
            (score, frac_in)
        };

        let pick_for_radius = |r: i32| -> (i32, i32, f32, f32) {
            let step = (bw.max(bh) / 14).clamp(4, 14) as i32;
            let mut best = (cx, cy, f32::NEG_INFINITY, 0.0f32);
            let mut gy = min_y as i32 + r / 2;
            while gy <= max_y as i32 - r / 2 {
                let mut gx = min_x as i32 + r / 2;
                while gx <= max_x as i32 - r / 2 {
                    let lx = (gx - min_x as i32) as usize;
                    let ly = (gy - min_y as i32) as usize;
                    if lx < bw && ly < bh && inside[ly * bw + lx] {
                        let (sc, frac_in) = score_at(gx, gy, r);
                        if sc > best.2 {
                            best = (gx, gy, sc, frac_in);
                        }
                    }
                    gx += step;
                }
                gy += step;
            }
            // Also check horizontal flank candidates beside centroid (great for wide flat tiles like 1F).
            for dx in [22, -22, 32, -32, 42, -42] {
                let gx = cx + dx;
                let gy = cy;
                let lx = gx - min_x as i32;
                let ly = gy - min_y as i32;
                if lx >= 0
                    && ly >= 0
                    && (lx as usize) < bw
                    && (ly as usize) < bh
                    && inside[(ly as usize) * bw + (lx as usize)]
                {
                    let (sc, frac_in) = score_at(gx, gy, r);
                    if sc > best.2 {
                        best = (gx, gy, sc, frac_in);
                    }
                }
            }
            best
        };

        let (bx, by, _bsc, bfrac) = pick_for_radius(base_radius);
        if bfrac >= 0.85 {
            return (bx, by, base_radius);
        }
        // Compact badge for small/narrow territories so it stays clean and off neighbor labels.
        let small_r = (base_radius - 4).max(9);
        let (sx_pos, sy_pos, _ssc, sfrac) = pick_for_radius(small_r);
        if sfrac >= bfrac {
            (sx_pos, sy_pos, small_r)
        } else {
            (bx, by, base_radius)
        }
    }

    /// Builds a boolean mask covering all territory label pixels plus a `pad`-pixel halo so
    /// rail lines skip cleanly around text labels without obscuring them.
    pub fn padded_text_mask(&self, pad: i32) -> Vec<bool> {
        if pad == 4 {
            return self.cached_text_mask_4.clone();
        }
        build_padded_text_mask(self.width, self.height, &self.text_pixels, pad)
    }

    /// Paints Campaign-mode occupied territories in an Unciv / WorldBox style:
    /// tinted interiors over the underlying biome terrain, diagonal hatch on unsupplied
    /// tiles, capital mask blending, and thick nation-colored borders strictly along
    /// outer frontiers (enemy, unclaimed, or sea), leaving same-nation seams clean.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_campaign_territories(
        &self,
        rgba: &mut [u8],
        claims: &[(&str, usize, bool, bool)], // (territory_id, nation_idx, is_capital, is_unsupplied)
        nation_colors: &[([u8; 4], [u8; 4])], // (fill, capital_mask_fill)
        capital_mask: Option<&CapitalMask>,
    ) {
        self.fill_territories_with_borders(rgba, claims, nation_colors, capital_mask, false);
    }

    /// Paints classic non-Campaign territories with solid opaque fills and crisp darkened outer
    /// nation frontier borders (same-nation internal seams stay clean).
    #[allow(clippy::too_many_arguments)]
    pub fn fill_classic_territories(
        &self,
        rgba: &mut [u8],
        claims: &[(&str, usize, bool, bool)],
        nation_colors: &[([u8; 4], [u8; 4])],
        capital_mask: Option<&CapitalMask>,
    ) {
        self.fill_territories_with_borders(rgba, claims, nation_colors, capital_mask, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_territories_with_borders(
        &self,
        rgba: &mut [u8],
        claims: &[(&str, usize, bool, bool)],
        nation_colors: &[([u8; 4], [u8; 4])],
        capital_mask: Option<&CapitalMask>,
        solid_fill: bool,
    ) {
        if claims.is_empty() || nation_colors.is_empty() {
            return;
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let total = w * h;
        let mut owner_grid = vec![0u16; total];
        const UNCLAIMED: u16 = u16::MAX;

        // First mark every unclaimed territory so border rays can distinguish land vs sea.
        for components in self.territories.values() {
            for comp in components {
                for &span in &comp.spans {
                    let y = unpack_y(span) as usize;
                    let x0 = unpack_x_start(span) as usize;
                    let len = unpack_len(span) as usize;
                    let row = y * w + x0;
                    for cell in &mut owner_grid[row..row + len] {
                        *cell = UNCLAIMED;
                    }
                }
            }
        }

        // Now stamp claimed territories with 1-based nation index.
        for &(tid, n_idx, _, _) in claims {
            let Some(components) = self.territories.get(tid) else {
                continue;
            };
            let code = (n_idx + 1) as u16;
            for comp in components {
                for &span in &comp.spans {
                    let y = unpack_y(span) as usize;
                    let x0 = unpack_x_start(span) as usize;
                    let len = unpack_len(span) as usize;
                    let row = y * w + x0;
                    for cell in &mut owner_grid[row..row + len] {
                        *cell = code;
                    }
                }
            }
        }

        // Scale border thickness and tile-border bridge radius proportionally to map width.
        let border_px = ((self.width as f32 / 2360.0) * 6.0).round().clamp(3.0, 7.0) as usize;
        let gap_px = ((self.width as f32 / 2360.0) * 4.0).round().clamp(3.0, 5.0) as usize;

        // Step 1: Simultaneously dilate all land labels across narrow brown tile borders (<= 2*gap_px).
        // Curved/tangent internal seams between same-nation tiles merge seamlessly with zero streaks.
        let mut bridge = owner_grid.clone();
        let mut next_bridge = bridge.clone();
        for _ in 0..gap_px {
            let mut changed = false;
            for y in 0..h {
                let row = y * w;
                for x in 0..w {
                    let idx = row + x;
                    if bridge[idx] != 0 {
                        continue;
                    }
                    let mut val = 0u16;
                    if x > 0 && bridge[idx - 1] != 0 {
                        val = bridge[idx - 1];
                    } else if x + 1 < w && bridge[idx + 1] != 0 {
                        val = bridge[idx + 1];
                    } else if y > 0 && bridge[idx - w] != 0 {
                        val = bridge[idx - w];
                    } else if y + 1 < h && bridge[idx + w] != 0 {
                        val = bridge[idx + w];
                    }
                    if val != 0 {
                        next_bridge[idx] = val;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
            bridge.copy_from_slice(&next_bridge);
        }

        // Step 2: Shrink true ocean (bridge == 0) back by gap_px across unowned border pixels only,
        // so coastlines match the exact thickness of enemy/unclaimed frontiers without creeping into
        // same-nation internal borders.
        let mut is_sea = vec![false; total];
        for (sea, &b) in is_sea.iter_mut().zip(&bridge) {
            if b == 0 {
                *sea = true;
            }
        }
        let mut next_sea = is_sea.clone();
        for _ in 0..gap_px {
            let mut changed = false;
            for y in 0..h {
                let row = y * w;
                for x in 0..w {
                    let idx = row + x;
                    if is_sea[idx] || owner_grid[idx] != 0 {
                        continue;
                    }
                    let touch = (x > 0 && is_sea[idx - 1])
                        || (x + 1 < w && is_sea[idx + 1])
                        || (y > 0 && is_sea[idx - w])
                        || (y + 1 < h && is_sea[idx + w]);
                    if touch {
                        next_sea[idx] = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
            is_sea.copy_from_slice(&next_sea);
        }

        // Step 3: Seed a uniform chamfer distance field (cardinal = 10, diagonal = 14) strictly
        // from true outer frontier edges (enemy, unclaimed, or sea), then expand inward inside each
        // nation's own pixels.
        let max_cost = (border_px * 10) as u16;
        const INF: u16 = u16::MAX;
        let mut dist = vec![INF; total];
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); max_cost as usize + 1];

        let push_seed = |idx: usize, d: u16, dist: &mut [u16], buckets: &mut [Vec<usize>]| {
            if d <= max_cost && d < dist[idx] {
                dist[idx] = d;
                buckets[d as usize].push(idx);
            }
        };

        for &(tid, _n_idx, _, _) in claims {
            let Some(components) = self.territories.get(tid) else {
                continue;
            };
            for comp in components {
                for &span in &comp.spans {
                    let y = unpack_y(span) as usize;
                    let x0 = unpack_x_start(span) as usize;
                    let len = unpack_len(span) as usize;
                    let row = y * w;
                    for dx in 0..len {
                        let x = x0 + dx;
                        let idx = row + x;
                        let at_edge = x == 0
                            || y == 0
                            || x + 1 >= w
                            || y + 1 >= h
                            || is_sea[idx - 1]
                            || is_sea[idx + 1]
                            || is_sea[idx - w]
                            || is_sea[idx + w];
                        if at_edge {
                            push_seed(idx, 15, &mut dist, &mut buckets);
                        }
                    }
                }
            }
        }

        // Also seed enemy/unclaimed frontiers where bridge meets a different non-zero label.
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let idx = row + x;
                let code = bridge[idx];
                if code == 0 || code == UNCLAIMED {
                    continue;
                }
                let mut foreign = false;
                if x > 0 {
                    let q = bridge[idx - 1];
                    if q != 0 && q != code {
                        foreign = true;
                    }
                }
                if !foreign && x + 1 < w {
                    let q = bridge[idx + 1];
                    if q != 0 && q != code {
                        foreign = true;
                    }
                }
                if !foreign && y > 0 {
                    let q = bridge[idx - w];
                    if q != 0 && q != code {
                        foreign = true;
                    }
                }
                if !foreign && y + 1 < h {
                    let q = bridge[idx + w];
                    if q != 0 && q != code {
                        foreign = true;
                    }
                }
                if foreign {
                    push_seed(idx, 0, &mut dist, &mut buckets);
                }
            }
        }

        // Dial's bucket Dijkstra within each nation's bridged mask up to max_cost.
        let n_dirs: [(isize, isize, u16); 8] = [
            (1, 0, 10),
            (-1, 0, 10),
            (0, 1, 10),
            (0, -1, 10),
            (1, 1, 14),
            (1, -1, 14),
            (-1, 1, 14),
            (-1, -1, 14),
        ];
        for cost in 0..=max_cost as usize {
            while let Some(idx) = buckets[cost].pop() {
                if dist[idx] != cost as u16 {
                    continue;
                }
                let code = bridge[idx];
                let x = (idx % w) as isize;
                let y = (idx / w) as isize;
                for &(dx, dy, step) in &n_dirs {
                    let nc = cost as u16 + step;
                    if nc > max_cost {
                        continue;
                    }
                    let nx = x + dx;
                    let ny = y + dy;
                    if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                        continue;
                    }
                    let nidx = ny as usize * w + nx as usize;
                    if bridge[nidx] != code {
                        continue;
                    }
                    if nc < dist[nidx] {
                        dist[nidx] = nc;
                        buckets[nc as usize].push(nidx);
                    }
                }
            }
        }

        let border_color_for = |fill: [u8; 4]| -> [u8; 4] {
            let lum = 0.299 * fill[0] as f32 + 0.587 * fill[1] as f32 + 0.114 * fill[2] as f32;
            if solid_fill {
                if lum < 45.0 {
                    [
                        (fill[0] as f32 + 52.0).min(255.0).round() as u8,
                        (fill[1] as f32 + 52.0).min(255.0).round() as u8,
                        (fill[2] as f32 + 52.0).min(255.0).round() as u8,
                        255,
                    ]
                } else {
                    [
                        (fill[0] as f32 * 0.68).round() as u8,
                        (fill[1] as f32 * 0.68).round() as u8,
                        (fill[2] as f32 * 0.68).round() as u8,
                        255,
                    ]
                }
            } else if lum > 195.0 {
                [
                    (fill[0] as f32 * 0.76).round() as u8,
                    (fill[1] as f32 * 0.76).round() as u8,
                    (fill[2] as f32 * 0.76).round() as u8,
                    255,
                ]
            } else {
                [fill[0], fill[1], fill[2], 255]
            }
        };

        let blend = |dst: [u8; 4], src: [u8; 4], alpha: f32| -> [u8; 4] {
            let inv = 1.0 - alpha;
            [
                (dst[0] as f32 * inv + src[0] as f32 * alpha).round() as u8,
                (dst[1] as f32 * inv + src[1] as f32 * alpha).round() as u8,
                (dst[2] as f32 * inv + src[2] as f32 * alpha).round() as u8,
                255,
            ]
        };

        let has_mask = capital_mask.is_some_and(|m| m.covers(self.width, self.height));

        for &(tid, n_idx, is_capital, is_unsupplied) in claims {
            let Some(components) = self.territories.get(tid) else {
                continue;
            };
            let (fill, mask_fill) = nation_colors[n_idx];
            let border_col = border_color_for(fill);
            let tint_alpha = if is_capital { 0.44 } else { 0.34 };

            for comp in components {
                for &span in &comp.spans {
                    let y = unpack_y(span) as usize;
                    let x0 = unpack_x_start(span) as usize;
                    let len = unpack_len(span) as usize;
                    let row = y * w;

                    for dx in 0..len {
                        let x = x0 + dx;
                        let idx = row + x;
                        let off = idx * 4;

                        if dist[idx] <= max_cost {
                            rgba[off..off + 4].copy_from_slice(&border_col);
                        } else if solid_fill {
                            let mut col = fill;
                            if is_capital && has_mask {
                                if let Some(mask) = capital_mask {
                                    let mw = mask.width as usize;
                                    if mask.opaque[y * mw + x] {
                                        col = mask_fill;
                                    }
                                }
                            }
                            rgba[off..off + 4].copy_from_slice(&col);
                        } else {
                            let base = [rgba[off], rgba[off + 1], rgba[off + 2], 255];
                            let mut col = blend(base, fill, tint_alpha);
                            if is_capital && has_mask {
                                if let Some(mask) = capital_mask {
                                    let mw = mask.width as usize;
                                    if mask.opaque[y * mw + x] {
                                        col = blend(col, mask_fill, 0.85);
                                    }
                                }
                            } else if is_unsupplied && (x + y) % 14 < 5 {
                                col = [
                                    (col[0] as f32 * 0.56).round() as u8,
                                    (col[1] as f32 * 0.56).round() as u8,
                                    (col[2] as f32 * 0.56).round() as u8,
                                    255,
                                ];
                            }
                            rgba[off..off + 4].copy_from_slice(&col);
                        }
                    }
                }
            }
        }
    }

    /// Paints a regular territory onto an RGBA pixel slice using precomputed horizontal spans.
    pub fn fill_territory(&self, rgba: &mut [u8], id: &str, fill: [u8; 4]) {
        let Some(components) = self.territories.get(id) else {
            return;
        };
        let w = self.width as usize;
        for comp in components {
            if comp.base_rgba == fill {
                continue;
            }
            for &span in &comp.spans {
                let y = unpack_y(span) as usize;
                let x_start = unpack_x_start(span) as usize;
                let len = unpack_len(span) as usize;
                let start = (y * w + x_start) * 4;
                let end = start + len * 4;
                for px in rgba[start..end].as_chunks_mut::<4>().0 {
                    px.copy_from_slice(&fill);
                }
            }
        }
    }

    /// Paints a subtle diagonal hatch overlay over a filled territory to mark unsupplied pockets.
    pub fn fill_territory_hatched(&self, rgba: &mut [u8], id: &str, fill: [u8; 4]) {
        let Some(components) = self.territories.get(id) else {
            return;
        };
        let stripe = [
            (fill[0] as f32 * 0.48) as u8,
            (fill[1] as f32 * 0.48) as u8,
            (fill[2] as f32 * 0.48) as u8,
            fill[3],
        ];
        let w = self.width as usize;
        for comp in components {
            for &span in &comp.spans {
                let y = unpack_y(span) as usize;
                let x_start = unpack_x_start(span) as usize;
                let len = unpack_len(span) as usize;
                let start = (y * w + x_start) * 4;
                let end = start + len * 4;
                for (dx, px) in rgba[start..end]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    if (x_start + dx + y) % 14 < 5 {
                        px.copy_from_slice(&stripe);
                    } else {
                        px.copy_from_slice(&fill);
                    }
                }
            }
        }
    }

    /// Paints a capital territory onto an RGBA pixel slice using precomputed spans and mask.
    pub fn fill_capital_territory(
        &self,
        rgba: &mut [u8],
        id: &str,
        fill: [u8; 4],
        mask_fill: [u8; 4],
        mask: &CapitalMask,
    ) {
        if !mask.covers(self.width, self.height) {
            return;
        }
        let Some(components) = self.territories.get(id) else {
            return;
        };
        let w = self.width as usize;
        let mw = mask.width as usize;
        for comp in components {
            if comp.base_rgba == fill {
                continue;
            }
            for &span in &comp.spans {
                let y = unpack_y(span) as usize;
                let x_start = unpack_x_start(span) as usize;
                let len = unpack_len(span) as usize;
                let row_px = y * w + x_start;
                let mask_row = y * mw + x_start;
                for i in 0..len {
                    let off = (row_px + i) * 4;
                    let color = if mask_fill != fill && mask.opaque[mask_row + i] {
                        mask_fill
                    } else {
                        fill
                    };
                    rgba[off..off + 4].copy_from_slice(&color);
                }
            }
        }
    }

    /// Composites the precomputed sparse text layer onto `rgba`, matching Java2D `SrcOver`.
    pub fn draw_text_layer(&self, rgba: &mut [u8]) {
        if self.text_pixels.is_empty() {
            return;
        }
        if !self.text_has_translucent {
            for tp in &self.text_pixels {
                let off = tp.index * 4;
                rgba[off..off + 4].copy_from_slice(&tp.rgba);
            }
        } else {
            for tp in &self.text_pixels {
                let off = tp.index * 4;
                let dst = [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]];
                let blended = if tp.rgba[3] == 255 {
                    tp.rgba
                } else {
                    blend_src_over(tp.rgba, dst)
                };
                rgba[off..off + 4].copy_from_slice(&blended);
            }
        }
    }
}

/// Straight-alpha SrcOver blend matching `MapRenderTemplate.blendSrcOver`.
#[inline]
pub fn blend_src_over(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as u32;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let psr = mul8(src[0] as u32, sa);
    let psg = mul8(src[1] as u32, sa);
    let psb = mul8(src[2] as u32, sa);
    let da = dst[3] as u32;
    if da == 0 {
        return [
            ((psr * 255) / sa) as u8,
            ((psg * 255) / sa) as u8,
            ((psb * 255) / sa) as u8,
            sa as u8,
        ];
    }
    let inv = 255 - sa;
    let rr = (psr + mul8(dst[0] as u32, inv)).min(255) as u8;
    let rg = (psg + mul8(dst[1] as u32, inv)).min(255) as u8;
    let rb = (psb + mul8(dst[2] as u32, inv)).min(255) as u8;
    [rr, rg, rb, 255]
}

#[inline]
fn mul8(a: u32, b: u32) -> u32 {
    let t = a * b + 0x80;
    ((t >> 8) + t) >> 8
}

#[inline]
fn pack_span(y: u32, x_start: u32, len: u32) -> u64 {
    ((y as u64) << (COORD_BITS * 2)) | ((x_start as u64) << COORD_BITS) | (len as u64)
}

#[inline]
fn unpack_y(span: u64) -> u32 {
    (span >> (COORD_BITS * 2)) as u32
}

#[inline]
fn unpack_x_start(span: u64) -> u32 {
    ((span >> COORD_BITS) & COORD_MASK) as u32
}

#[inline]
fn unpack_len(span: u64) -> u32 {
    (span & COORD_MASK) as u32
}

fn extract_text_overlay(text_img: &RgbaImage, width: u32, height: u32) -> (Vec<TextPixel>, bool) {
    let scan_w = width.min(text_img.width()) as usize;
    let scan_h = height.min(text_img.height()) as usize;
    let w = width as usize;
    let mut pixels = Vec::new();
    let mut has_translucent = false;

    for y in 0..scan_h {
        let row_off = y * w;
        for x in 0..scan_w {
            let p = text_img.get_pixel(x as u32, y as u32).0;
            if p[3] != 0 {
                if p[3] != 255 {
                    has_translucent = true;
                }
                pixels.push(TextPixel {
                    index: row_off + x,
                    rgba: p,
                });
            }
        }
    }
    (pixels, has_translucent)
}

struct SpanBuilder<'a> {
    width: usize,
    height: usize,
    base_rgba: &'a [u8],
    component_mark: Vec<u32>,
    queue: Vec<usize>,
}

impl<'a> SpanBuilder<'a> {
    fn new(width: u32, height: u32, base_rgba: &'a [u8]) -> Self {
        let w = width as usize;
        let h = height as usize;
        Self {
            width: w,
            height: h,
            base_rgba,
            component_mark: vec![0; w * h],
            queue: Vec::with_capacity(4096),
        }
    }

    #[inline]
    fn pixel_at(&self, idx: usize) -> [u8; 4] {
        let off = idx * 4;
        [
            self.base_rgba[off],
            self.base_rgba[off + 1],
            self.base_rgba[off + 2],
            self.base_rgba[off + 3],
        ]
    }

    fn collect_component(
        &mut self,
        start_x: u32,
        start_y: u32,
        _territory_index: usize,
        mark: u32,
    ) -> Option<ComponentSpans> {
        let start_idx = (start_y as usize) * self.width + (start_x as usize);
        if self.component_mark[start_idx] == mark {
            return None;
        }
        let base_rgba = self.pixel_at(start_idx);
        self.queue.clear();
        self.queue.push(start_idx);
        let mut head = 0usize;
        let mut spans = Vec::with_capacity(128);

        while head < self.queue.len() {
            let seed = self.queue[head];
            head += 1;
            if self.component_mark[seed] == mark || self.pixel_at(seed) != base_rgba {
                continue;
            }
            let y = seed / self.width;
            let row_start = y * self.width;
            let x = seed - row_start;

            let mut x_left = x;
            while x_left > 0
                && self.component_mark[row_start + x_left - 1] != mark
                && self.pixel_at(row_start + x_left - 1) == base_rgba
            {
                x_left -= 1;
            }
            let mut x_right = x + 1;
            while x_right < self.width
                && self.component_mark[row_start + x_right] != mark
                && self.pixel_at(row_start + x_right) == base_rgba
            {
                x_right += 1;
            }

            for m in &mut self.component_mark[row_start + x_left..row_start + x_right] {
                *m = mark;
            }

            spans.push(pack_span(
                y as u32,
                x_left as u32,
                (x_right - x_left) as u32,
            ));

            if y > 0 {
                self.enqueue_row(row_start - self.width, x_left, x_right, mark, base_rgba);
            }
            if y + 1 < self.height {
                self.enqueue_row(row_start + self.width, x_left, x_right, mark, base_rgba);
            }
        }

        spans.sort_unstable();
        Some(ComponentSpans { base_rgba, spans })
    }

    fn enqueue_row(
        &mut self,
        neighbor_row_start: usize,
        x_left: usize,
        x_right: usize,
        mark: u32,
        base_rgba: [u8; 4],
    ) {
        let mut in_run = false;
        for col in x_left..x_right {
            let idx = neighbor_row_start + col;
            let matches = self.component_mark[idx] != mark && self.pixel_at(idx) == base_rgba;
            if matches {
                if !in_run {
                    self.queue.push(idx);
                    in_run = true;
                }
            } else {
                in_run = false;
            }
        }
    }
}

/// Ensures `Cursor` isn't flagged unused if we extend with streaming helpers.
#[allow(dead_code)]
fn _dummy_cursor(_: Cursor<&[u8]>) {}

fn compute_territory_centroids(
    territories: &HashMap<String, Vec<ComponentSpans>>,
) -> HashMap<String, (i32, i32)> {
    let mut out = HashMap::with_capacity(territories.len());
    for (id, comps) in territories {
        let mut sx = 0u64;
        let mut sy = 0u64;
        let mut count = 0u64;
        for comp in comps {
            for &span in &comp.spans {
                let y = unpack_y(span) as u64;
                let x_start = unpack_x_start(span) as u64;
                let len = unpack_len(span) as u64;
                if len == 0 {
                    continue;
                }
                sx += (x_start + len / 2) * len;
                sy += y * len;
                count += len;
            }
        }
        if let (Some(cx), Some(cy)) = (sx.checked_div(count), sy.checked_div(count)) {
            out.insert(id.clone(), (cx as i32, cy as i32));
        }
    }
    out
}

fn build_padded_text_mask(
    width: u32,
    height: u32,
    text_pixels: &[TextPixel],
    pad: i32,
) -> Vec<bool> {
    let w = width as usize;
    let h = height as usize;
    let mut mask = vec![false; w * h];
    if text_pixels.is_empty() {
        return mask;
    }
    let wi = w as i32;
    let hi = h as i32;
    let r2 = pad * pad;
    for tp in text_pixels {
        if tp.rgba[3] < 96 {
            continue;
        }
        let cx = (tp.index % w) as i32;
        let cy = (tp.index / w) as i32;
        for dy in -pad..=pad {
            let ny = cy + dy;
            if ny < 0 || ny >= hi {
                continue;
            }
            for dx in -pad..=pad {
                if dx * dx + dy * dy > r2 {
                    continue;
                }
                let nx = cx + dx;
                if nx >= 0 && nx < wi {
                    mask[ny as usize * w + nx as usize] = true;
                }
            }
        }
    }
    mask
}
