use std::num::NonZeroUsize;
use std::path::Path;

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use lru::LruCache;

use crate::template::blend_src_over;

/// Fonts bundled in `res/font/` (matching `Main.java:FONT_PATHS`).
const BUNDLED_FONT_FILES: &[&str] = &[
    "spectral/Spectral-Regular.ttf",
    "spectral/Spectral-Italic.ttf",
    "spectral/Spectral-Bold.ttf",
    "spectral/Spectral-Light.ttf",
    "spectral/Spectral-Medium.ttf",
    "raleway/Raleway-SemiBold.ttf",
    "open-sans/OpenSans-Regular.ttf",
    "noto-serif/NotoSerif-Regular.ttf",
    "noto-sans/NotoSans-Regular.ttf",
    "noto-mono/NotoMono-Regular.ttf",
    "noto-color-emoji/NotoColorEmoji.ttf",
    "noto-emoji/NotoEmoji-Regular.ttf",
];

/// Phase 2 typography spike test strings from `RUST_REWRITE.md`.
pub const TYPOGRAPHY_SPIKE_FIXTURES: &[(&str, &str)] = &[
    ("Latin", "German Empire"),
    ("Vietnamese", "Cộng hòa Việt Nam"),
    ("CJK", "日本帝国"),
    ("Arabic RTL", "الدولة العثمانية"),
    ("Indic", "भारत"),
    ("Flag Emoji", "Kingdom of France 🇫🇷"),
    ("ZWJ Emoji", "🏳️‍🌈 Republic"),
];

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct LabelCacheKey {
    pub text: String,
    pub family: String,
    pub weight: u16,
    pub size_hundredths: u32,
    pub rgba: [u8; 4],
    pub max_width: u32,
    pub crisp: bool,
    pub font_generation: u64,
}

#[derive(Clone, Debug)]
pub struct RasterizedLabel {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RasterizedLabel {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Bounded whole-label cache complementing `cosmic-text`'s internal glyph cache.
pub struct LabelCache {
    cache: LruCache<LabelCacheKey, RasterizedLabel>,
    max_bytes: usize,
    current_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

impl LabelCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            cache: LruCache::new(NonZeroUsize::new(max_entries.max(1)).unwrap()),
            max_bytes,
            current_bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn get(&mut self, key: &LabelCacheKey) -> Option<&RasterizedLabel> {
        if self.cache.contains(key) {
            self.hits += 1;
            self.cache.get(key)
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn insert(&mut self, key: LabelCacheKey, value: RasterizedLabel) {
        let entry_bytes = value.byte_len();
        if entry_bytes > self.max_bytes || key.text.len() > 256 {
            return;
        }
        if let Some(prev) = self.cache.put(key, value) {
            self.current_bytes = self.current_bytes.saturating_sub(prev.byte_len());
        }
        self.current_bytes += entry_bytes;
        while self.current_bytes > self.max_bytes {
            if let Some((_, evicted)) = self.cache.pop_lru() {
                self.current_bytes = self.current_bytes.saturating_sub(evicted.byte_len());
                self.evictions += 1;
            } else {
                break;
            }
        }
    }

    pub fn current_bytes(&self) -> usize {
        self.current_bytes
    }

    pub fn len(&self) -> usize {
        self.cache.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

/// Reusable typography engine owning `FontSystem`, `SwashCache`, and optional `LabelCache`.
pub struct TypographyEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    pub label_cache: LabelCache,
    font_generation: u64,
    loaded_font_files: usize,
}

impl TypographyEngine {
    /// Initializes with system fonts plus all bundled fonts found in `fonts_dir`.
    pub fn new(fonts_dir: &Path) -> Self {
        let mut font_system = FontSystem::new();
        let mut loaded = 0usize;
        for rel in BUNDLED_FONT_FILES {
            let path = fonts_dir.join(rel);
            if path.is_file() && font_system.db_mut().load_font_file(&path).is_ok() {
                loaded += 1;
            }
        }
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            label_cache: LabelCache::new(512, 8 * 1024 * 1024),
            font_generation: 1,
            loaded_font_files: loaded,
        }
    }

    pub fn loaded_font_files(&self) -> usize {
        self.loaded_font_files
    }

    /// Returns `true` if `font_system`'s database contains a font matching `family_name`.
    pub fn has_family(&self, family_name: &str) -> bool {
        self.font_system.db().faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(family_name))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_label(
        &mut self,
        text: &str,
        family: &str,
        bold: bool,
        font_size: f32,
        rgba: [u8; 4],
        max_width: u32,
    ) -> RasterizedLabel {
        self.rasterize_label_styled(text, family, bold, font_size, rgba, max_width, false)
    }

    /// Rasterizes a text label, optionally snapping monochrome glyph alpha to crisp 1-bit edges
    /// (thresholded coverage) to match headless Java2D's aliased panel typography. Color emoji
    /// pixels are left antialiased so flags and icons keep full color fidelity.
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_label_styled(
        &mut self,
        text: &str,
        family: &str,
        bold: bool,
        font_size: f32,
        rgba: [u8; 4],
        max_width: u32,
        crisp: bool,
    ) -> RasterizedLabel {
        let key = LabelCacheKey {
            text: text.to_owned(),
            family: family.to_owned(),
            weight: if bold {
                Weight::BOLD.0
            } else {
                Weight::NORMAL.0
            },
            size_hundredths: (font_size * 100.0).round() as u32,
            rgba,
            max_width,
            crisp,
            font_generation: self.font_generation,
        };
        if let Some(hit) = self.label_cache.get(&key) {
            return hit.clone();
        }

        let line_height = (font_size * 1.35).ceil().max(font_size);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_size(&mut self.font_system, Some(max_width as f32), None);
        let attrs = Attrs::new().family(Family::Name(family)).weight(if bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        });
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

        // Compute tight rendered width & height from layout runs, and detect RTL right-alignment
        // offset so pure-RTL strings aren't clipped past `out_w`.
        let mut max_w = 0.0f32;
        let mut min_glyph_x = f32::INFINITY;
        let mut lines = 0usize;
        for run in buffer.layout_runs() {
            max_w = max_w.max(run.line_w);
            for glyph in run.glyphs {
                min_glyph_x = min_glyph_x.min(glyph.x);
            }
            lines += 1;
        }
        let shift_x = if min_glyph_x.is_finite() && min_glyph_x > 1.0 {
            min_glyph_x.floor() as i32
        } else {
            0
        };
        let out_w = (max_w.ceil() as u32 + 4).clamp(1, max_width.max(4));
        let out_h = ((lines.max(1) as f32) * line_height).ceil().max(1.0) as u32;
        let mut pixels = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        let text_color = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);

        buffer.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            text_color,
            |x, y, w, h, color| {
                let mut src = [color.r(), color.g(), color.b(), color.a()];
                if src[3] == 0 {
                    return;
                }
                if crisp && src[0] == rgba[0] && src[1] == rgba[1] && src[2] == rgba[2] {
                    // Threshold monochrome glyph coverage for crisp 1-bit strokes like headless Java2D.
                    if src[3] >= 120 {
                        src[3] = rgba[3];
                    } else {
                        return;
                    }
                }
                let x = x - shift_x;
                for dy in 0..h {
                    let py = y + dy as i32;
                    if py < 0 || py >= out_h as i32 {
                        continue;
                    }
                    for dx in 0..w {
                        let px = x + dx as i32;
                        if px < 0 || px >= out_w as i32 {
                            continue;
                        }
                        let off = ((py as usize) * (out_w as usize) + (px as usize)) * 4;
                        let dst = [
                            pixels[off],
                            pixels[off + 1],
                            pixels[off + 2],
                            pixels[off + 3],
                        ];
                        let blended = blend_src_over(src, dst);
                        pixels[off..off + 4].copy_from_slice(&blended);
                    }
                }
            },
        );

        let label = RasterizedLabel {
            width: out_w,
            height: out_h,
            rgba: pixels,
        };
        self.label_cache.insert(key, label.clone());
        label
    }

    /// Mirrors `FontUtil.getOptimalSize`: binary-searches the largest font size in
    /// `[min_size, max_size]` whose shaped width fits within `rect_w`.
    pub fn optimal_font_size(
        &mut self,
        text: &str,
        family: &str,
        bold: bool,
        rect_w: f32,
        min_size: f32,
        max_size: f32,
    ) -> f32 {
        let mut lo = min_size;
        let mut hi = max_size;
        let mut best = min_size;
        let attrs = Attrs::new().family(Family::Name(family)).weight(if bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        });

        for _ in 0..16 {
            if (hi - lo).abs() < 0.25 {
                break;
            }
            let mid = (lo + hi) * 0.5;
            let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(mid, mid * 1.25));
            buffer.set_size(&mut self.font_system, Some(rect_w * 4.0), None);
            buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
            buffer.shape_until_scroll(&mut self.font_system, false);
            let measured_w = buffer
                .layout_runs()
                .map(|r| r.line_w)
                .fold(0.0f32, f32::max);
            if measured_w <= rect_w {
                best = mid;
                lo = mid;
            } else {
                hi = mid;
            }
        }
        best
    }

    /// Composites a label inside `[x1..=x2, y1..=y2]` matching `ImageUtil.paintTextWithBounds`.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_text_in_bounds(
        &mut self,
        dst: &mut [u8],
        dst_w: u32,
        dst_h: u32,
        text: &str,
        family: &str,
        bold: bool,
        rgba: [u8; 4],
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        right_align: bool,
        center: bool,
        min_size: f32,
        max_size: f32,
    ) {
        self.paint_text_in_bounds_styled(
            dst,
            dst_w,
            dst_h,
            text,
            family,
            bold,
            rgba,
            x1,
            y1,
            x2,
            y2,
            right_align,
            center,
            min_size,
            max_size,
            false,
        );
    }

    /// Same as `paint_text_in_bounds`, with an option for crisp 1-bit aliased text.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_text_in_bounds_styled(
        &mut self,
        dst: &mut [u8],
        dst_w: u32,
        dst_h: u32,
        text: &str,
        family: &str,
        bold: bool,
        rgba: [u8; 4],
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        right_align: bool,
        center: bool,
        min_size: f32,
        max_size: f32,
        crisp: bool,
    ) {
        let text = if text.trim().is_empty() {
            "[Blank]"
        } else {
            text
        };
        let rect_w = (x2 - x1).abs().max(1) as u32;
        let rect_h = (y2 - y1).abs().max(1) as u32;
        let size = self.optimal_font_size(text, family, bold, rect_w as f32, min_size, max_size);
        let label = self.rasterize_label_styled(text, family, bold, size, rgba, rect_w, crisp);

        let draw_x = if center {
            x1 + (rect_w as i32 - label.width as i32) / 2
        } else if right_align {
            x1 + rect_w as i32 - label.width as i32
        } else {
            x1
        };
        let draw_y = y1 + (rect_h as i32 - label.height as i32) / 2;

        blit_rgba(dst, dst_w, dst_h, &label, draw_x, draw_y);
    }

    /// Renders the Phase 2 Unicode & color-emoji spike contact sheet over light and dark rows.
    pub fn render_typography_spike(&mut self) -> (u32, u32, Vec<u8>) {
        let width = 760u32;
        let row_h = 56u32;
        let height = row_h * (TYPOGRAPHY_SPIKE_FIXTURES.len() as u32) + 20;
        let mut rgba = vec![240u8; (width as usize) * (height as usize) * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[240, 236, 228, 255]);
        }

        for (i, &(label_name, sample)) in TYPOGRAPHY_SPIKE_FIXTURES.iter().enumerate() {
            let y = 10 + (i as u32) * row_h;
            // Left half: light surface with dark text
            for ry in y..(y + row_h - 6) {
                let row_off = (ry as usize) * (width as usize) * 4;
                for rx in 16..375 {
                    let off = row_off + rx * 4;
                    rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
                // Right half: dark surface with light text
                for rx in 385..744 {
                    let off = row_off + rx * 4;
                    rgba[off..off + 4].copy_from_slice(&[34, 38, 46, 255]);
                }
            }

            let tag = format!("{label_name}: {sample}");
            self.paint_text_in_bounds(
                &mut rgba,
                width,
                height,
                &tag,
                "Open Sans",
                false,
                [40, 32, 24, 255],
                24,
                y as i32,
                368,
                (y + row_h - 6) as i32,
                false,
                false,
                14.0,
                22.0,
            );
            self.paint_text_in_bounds(
                &mut rgba,
                width,
                height,
                sample,
                "Open Sans",
                false,
                [245, 245, 245, 255],
                394,
                y as i32,
                736,
                (y + row_h - 6) as i32,
                false,
                false,
                14.0,
                24.0,
            );
        }

        (width, height, rgba)
    }
}

pub fn blit_rgba(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &RasterizedLabel,
    origin_x: i32,
    origin_y: i32,
) {
    for sy in 0..src.height {
        let dy = origin_y + sy as i32;
        if dy < 0 || dy >= dst_h as i32 {
            continue;
        }
        for sx in 0..src.width {
            let dx = origin_x + sx as i32;
            if dx < 0 || dx >= dst_w as i32 {
                continue;
            }
            let s_off = ((sy as usize) * (src.width as usize) + (sx as usize)) * 4;
            let s_px = [
                src.rgba[s_off],
                src.rgba[s_off + 1],
                src.rgba[s_off + 2],
                src.rgba[s_off + 3],
            ];
            if s_px[3] == 0 {
                continue;
            }
            let d_off = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            let d_px = [dst[d_off], dst[d_off + 1], dst[d_off + 2], dst[d_off + 3]];
            let blended = blend_src_over(s_px, d_px);
            dst[d_off..d_off + 4].copy_from_slice(&blended);
        }
    }
}
