use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::legacy::{LegacyColor, LegacyPalette};

/// Format identifier written into `.rsp` (Rusky Palette) JSON files.
pub const RSP_FORMAT: &str = "rsp";
/// Current `.rsp` schema version.
pub const RSP_VERSION: u32 = 1;

/// Human-readable color entry inside a `.rsp` (Rusky Palette) file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RspColor {
    pub order: i32,
    pub name: String,
    pub hex: String,
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Human-readable JSON palette format (`.rsp`) for `rusky` / `hyd.rs`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RspPalette {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default = "default_border_hex")]
    pub border_color: String,
    #[serde(default = "default_text_hex")]
    pub text_color: String,
    #[serde(default = "default_territory_hex")]
    pub territory_color: String,
    #[serde(default = "default_land_hex")]
    pub land_color: String,
    #[serde(default = "default_water_hex")]
    pub water_color: String,
    #[serde(default = "default_connection_hex")]
    pub connection_color: String,
    pub colors: Vec<RspColor>,
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_border_hex() -> String {
    rgb_to_hex(116, 79, 40)
}
fn default_text_hex() -> String {
    rgb_to_hex(116, 79, 40)
}
fn default_territory_hex() -> String {
    rgb_to_hex(224, 219, 227)
}
fn default_land_hex() -> String {
    rgb_to_hex(200, 183, 173)
}
fn default_water_hex() -> String {
    rgb_to_hex(192, 163, 146)
}
fn default_connection_hex() -> String {
    rgb_to_hex(148, 125, 111)
}

pub fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Parses `#RRGGBB` or `RRGGBB` (optionally `#RGB`).
pub fn parse_hex_rgb(input: &str) -> Result<(u8, u8, u8), String> {
    let s = input.trim().trim_start_matches('#');
    if s.len() == 3 && s.is_ascii() {
        let mut chars = s.chars();
        let expand = |c: char| -> Result<u8, String> {
            let d = c
                .to_digit(16)
                .ok_or_else(|| format!("Invalid hex color '{input}'."))? as u8;
            Ok(d * 17)
        };
        return Ok((
            expand(chars.next().unwrap())?,
            expand(chars.next().unwrap())?,
            expand(chars.next().unwrap())?,
        ));
    }
    if s.len() == 6 && s.is_ascii() {
        let r = u8::from_str_radix(&s[0..2], 16)
            .map_err(|_| format!("Invalid hex color '{input}'."))?;
        let g = u8::from_str_radix(&s[2..4], 16)
            .map_err(|_| format!("Invalid hex color '{input}'."))?;
        let b = u8::from_str_radix(&s[4..6], 16)
            .map_err(|_| format!("Invalid hex color '{input}'."))?;
        return Ok((r, g, b));
    }
    Err(format!(
        "Invalid hex color '{input}' (expected #RRGGBB or #RGB)."
    ))
}

/// Converts a `LegacyPalette` into a human-readable `.rsp` palette.
pub fn rsp_from_palette(pal: &LegacyPalette) -> RspPalette {
    let colors = pal
        .sorted_color_set
        .iter()
        .map(|c| RspColor {
            order: c.order,
            name: c.name.clone(),
            hex: rgb_to_hex(c.r, c.g, c.b),
            extra: BTreeMap::new(),
        })
        .collect();
    RspPalette {
        format: RSP_FORMAT.to_owned(),
        version: RSP_VERSION,
        name: pal.name.clone(),
        author: String::new(),
        border_color: rgb_to_hex(pal.border_color.r, pal.border_color.g, pal.border_color.b),
        text_color: rgb_to_hex(pal.text_color.r, pal.text_color.g, pal.text_color.b),
        territory_color: rgb_to_hex(
            pal.territory_color.r,
            pal.territory_color.g,
            pal.territory_color.b,
        ),
        land_color: rgb_to_hex(pal.land_color.r, pal.land_color.g, pal.land_color.b),
        water_color: rgb_to_hex(pal.water_color.r, pal.water_color.g, pal.water_color.b),
        connection_color: rgb_to_hex(
            pal.connection_color.r,
            pal.connection_color.g,
            pal.connection_color.b,
        ),
        colors,
        extra: BTreeMap::new(),
    }
}

impl RspPalette {
    /// Converts and validates this `.rsp` palette into the runtime `LegacyPalette`.
    pub fn to_legacy_palette(&self) -> Result<LegacyPalette, String> {
        if self.format != RSP_FORMAT {
            return Err(format!(
                "Invalid palette format: expected \"{RSP_FORMAT}\", got \"{}\".",
                self.format
            ));
        }
        if self.version != RSP_VERSION {
            return Err(format!(
                "Unsupported .rsp version: expected {RSP_VERSION}, got {}.",
                self.version
            ));
        }
        let mk = |name: &str, hex: &str| -> Result<LegacyColor, String> {
            let (r, g, b) = parse_hex_rgb(hex)?;
            Ok(LegacyColor {
                order: i32::MIN,
                name: name.to_owned(),
                r,
                g,
                b,
            })
        };
        let mut sorted_color_set = Vec::with_capacity(self.colors.len());
        for c in &self.colors {
            if c.name.trim().is_empty() {
                return Err("Palette color name cannot be blank.".to_owned());
            }
            let (r, g, b) = parse_hex_rgb(&c.hex)?;
            sorted_color_set.push(LegacyColor {
                order: c.order,
                name: c.name.trim().to_owned(),
                r,
                g,
                b,
            });
        }
        let mut pal = LegacyPalette {
            name: self.name.trim().to_owned(),
            text_color: mk("Text", &self.text_color)?,
            border_color: mk("Border", &self.border_color)?,
            territory_color: mk("Territory", &self.territory_color)?,
            land_color: mk("Land", &self.land_color)?,
            water_color: mk("Water", &self.water_color)?,
            connection_color: mk("Connection", &self.connection_color)?,
            sorted_color_set,
        };
        validate_palette(&mut pal)?;
        Ok(pal)
    }
}

/// Decodes a `.rsp` JSON palette into a validated `LegacyPalette`.
pub fn decode_rsp_bytes(bytes: &[u8]) -> Result<LegacyPalette, String> {
    let rsp: RspPalette =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid .rsp JSON: {e}"))?;
    rsp.to_legacy_palette()
}

/// Encodes a `LegacyPalette` into pretty-printed `.rsp` JSON bytes.
pub fn encode_rsp_bytes(pal: &LegacyPalette) -> Result<Vec<u8>, String> {
    let rsp = rsp_from_palette(pal);
    serde_json::to_vec_pretty(&rsp).map_err(|e| format!("Failed to encode .rsp JSON: {e}"))
}

/// Decodes either a `.rsp` (Rusky Palette) or a modern/legacy `.rkp` JSON palette.
pub fn decode_any_palette_bytes(bytes: &[u8]) -> Result<LegacyPalette, String> {
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) {
        if val.get("format").and_then(|v| v.as_str()) == Some(RSP_FORMAT) {
            return decode_rsp_bytes(bytes);
        }
    }
    decode_rkp_bytes(bytes)
}

/// Exact upstream `RkpPalette.DEFAULT_*` colors from `com.riskrieg:palette:1.1.0-4.2206`.
pub fn default_text_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Text".to_owned(),
        r: 116,
        g: 79,
        b: 40,
    }
}

pub fn default_border_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Border".to_owned(),
        r: 116,
        g: 79,
        b: 40,
    }
}

pub fn default_territory_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Territory".to_owned(),
        r: 224,
        g: 219,
        b: 227,
    }
}

pub fn default_land_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Land".to_owned(),
        r: 200,
        g: 183,
        b: 173,
    }
}

pub fn default_water_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Water".to_owned(),
        r: 192,
        g: 163,
        b: 146,
    }
}

pub fn default_connection_color() -> LegacyColor {
    LegacyColor {
        order: i32::MIN,
        name: "Connection".to_owned(),
        r: 148,
        g: 125,
        b: 111,
    }
}

fn color(order: i32, name: &str, r: u8, g: u8, b: u8) -> LegacyColor {
    LegacyColor {
        order,
        name: name.to_owned(),
        r,
        g,
        b,
    }
}

fn with_defaults(name: &str, colors: Vec<LegacyColor>) -> LegacyPalette {
    LegacyPalette {
        name: name.to_owned(),
        text_color: default_text_color(),
        border_color: default_border_color(),
        territory_color: default_territory_color(),
        land_color: default_land_color(),
        water_color: default_water_color(),
        connection_color: default_connection_color(),
        sorted_color_set: colors,
    }
}

/// Exact `RkpPalette.standard16()` ("Default-16").
pub fn standard16() -> LegacyPalette {
    with_defaults(
        "Default-16",
        vec![
            color(0, "Salmon", 255, 140, 150),
            color(1, "Lavender", 155, 120, 190),
            color(2, "Thistle", 215, 190, 240),
            color(3, "Ice", 195, 230, 255),
            color(4, "Sky", 120, 165, 215),
            color(5, "Sea", 140, 225, 175),
            color(6, "Forest", 85, 155, 60),
            color(7, "Sod", 170, 190, 95),
            color(8, "Cream", 255, 254, 208),
            color(9, "Sun", 240, 225, 80),
            color(10, "Gold", 255, 195, 5),
            color(11, "Cadmium", 250, 105, 65),
            color(12, "Sanguine", 95, 10, 0),
            color(13, "Mocha", 75, 40, 0),
            color(14, "Matte", 30, 30, 30),
            color(15, "Cobalt", 0, 50, 120),
        ],
    )
}

/// Exact `RkpPalette.original16()` ("Original-16").
pub fn original16() -> LegacyPalette {
    with_defaults(
        "Original-16",
        vec![
            color(0, "Cadmium", 240, 130, 50),
            color(1, "Sun", 241, 224, 82),
            color(2, "Sod", 171, 191, 94),
            color(3, "Sea", 140, 198, 183),
            color(4, "Sky", 122, 165, 217),
            color(5, "Burgundy", 111, 16, 56),
            color(6, "Sanguine", 104, 7, 2),
            color(7, "Bistre", 84, 35, 25),
            color(8, "Forest", 32, 64, 18),
            color(9, "Cobalt", 32, 42, 122),
            color(10, "Indigo", 39, 25, 79),
            color(11, "Amethyst", 82, 28, 124),
            color(12, "Gold", 227, 170, 49),
            color(13, "Tenn\u{00e9}", 193, 146, 114),
            color(14, "Gunmetal", 170, 159, 140),
            color(15, "Aphotic", 64, 49, 51),
        ],
    )
}

/// Exact `RkpPalette.desatur8()` ("Desatur-8").
pub fn desatur8() -> LegacyPalette {
    with_defaults(
        "Desatur-8",
        vec![
            color(0, "Merino", 240, 240, 225),
            color(1, "Canary", 255, 255, 143),
            color(2, "Algae", 123, 224, 152),
            color(3, "Bell", 132, 154, 216),
            color(4, "Peach", 232, 179, 130),
            color(5, "Blush", 216, 130, 142),
            color(6, "Lilac", 167, 118, 193),
            color(7, "Flint", 118, 114, 120),
        ],
    )
}

/// Exact `RkpPalette.pollen8()` ("Pollen-8").
pub fn pollen8() -> LegacyPalette {
    with_defaults(
        "Pollen-8",
        vec![
            color(0, "Verdigris", 52, 172, 186),
            color(1, "Bermuda", 114, 220, 187),
            color(2, "Powder", 255, 231, 214),
            color(3, "Jasmine", 255, 224, 126),
            color(4, "Flamingo", 255, 167, 165),
            color(5, "Penk", 238, 106, 124),
            color(6, "Plum", 171, 86, 117),
            color(7, "Ferra", 186, 108, 120),
        ],
    )
}

/// Exact `RkpPalette.gothic6()` ("Gothic-6").
pub fn gothic6() -> LegacyPalette {
    with_defaults(
        "Gothic-6",
        vec![
            color(0, "Mercury", 230, 230, 236),
            color(1, "Heather", 193, 193, 210),
            color(2, "Steel", 128, 128, 164),
            color(3, "Space", 51, 51, 70),
            color(4, "Mirage", 26, 26, 36),
            color(5, "Onyx", 14, 14, 18),
        ],
    )
}

/// Resolves a built-in preset name matching `ParseUtil.parsePalette`.
pub fn palette_preset(name: Option<&str>) -> LegacyPalette {
    match name.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("original") | Some("original-16") => original16(),
        Some("desatur") | Some("desatur-8") => desatur8(),
        Some("pollen") | Some("pollen-8") => pollen8(),
        Some("gothic") | Some("gothic-6") => gothic6(),
        _ => standard16(),
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LegacyRkpFile {
    #[serde(default)]
    name: Option<String>,
    color_set: Vec<LegacyRkpColorEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct LegacyRkpColorEntry {
    id: LegacyRkpColorId,
    name: String,
    r: u8,
    g: u8,
    b: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct LegacyRkpColorId {
    value: i32,
}

/// Exact equivalent of `com.riskrieg.codec.decode.RkpDecoder.decode(byte[])`.
///
/// Accepts both modern `RkpPalette` JSON and legacy `{ "colorSet": [...] }` JSON.
pub fn decode_rkp_bytes(bytes: &[u8]) -> Result<LegacyPalette, String> {
    if let Ok(mut pal) = serde_json::from_slice::<LegacyPalette>(bytes) {
        validate_palette(&mut pal)?;
        return Ok(pal);
    }
    if let Ok(legacy) = serde_json::from_slice::<LegacyRkpFile>(bytes) {
        let mut colors: Vec<LegacyColor> = legacy
            .color_set
            .into_iter()
            .map(|e| LegacyColor {
                order: e.id.value,
                name: e.name,
                r: e.r,
                g: e.g,
                b: e.b,
            })
            .collect();
        colors.sort_by_key(|c| c.order);
        let name = legacy
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Custom".to_owned());
        let mut pal = with_defaults(&name, colors);
        validate_palette(&mut pal)?;
        return Ok(pal);
    }
    Err("Could not load the provided palette file.".to_owned())
}

fn validate_palette(pal: &mut LegacyPalette) -> Result<(), String> {
    if pal.name.trim().is_empty() {
        return Err("Palette name cannot be blank.".to_owned());
    }
    pal.sorted_color_set.sort_by_key(|c| c.order);
    pal.sorted_color_set.dedup_by_key(|c| c.order);
    let len = pal.sorted_color_set.len();
    if !(2..=16).contains(&len) {
        return Err(format!(
            "Palette must contain between 2 and 16 unique colors (got {len})."
        ));
    }
    Ok(())
}
