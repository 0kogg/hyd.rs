use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::{
    decode_rkm, Alignment, Border, HorizontalAlignment, MapError, Nucleus, RkmMap, RkmMetadata,
    Territory, VerticalAlignment, RKM_SIGNATURE,
};

/// Format identifier written into `map.json` inside `.rsm` archives.
pub const RSM_FORMAT: &str = "rsm";
/// Current `.rsm` schema version.
pub const RSM_VERSION: u32 = 1;
/// ZIP local file header magic bytes (`PK\x03\x04`).
pub const ZIP_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
/// Maximum uncompressed size of any single file inside a `.rsm` archive (64 MiB).
const MAX_RSM_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum PNG header check size.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Errors produced when reading, validating, or writing `.rsm` (Rusky Map) archives.
#[derive(Debug, Error)]
pub enum RsmError {
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error in map.json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("legacy .rkm error: {0}")]
    Legacy(#[from] MapError),
    #[error("missing required archive entry: {0}")]
    MissingEntry(&'static str),
    #[error("archive entry {entry} exceeds size limit ({limit} bytes)")]
    EntryTooLarge { entry: String, limit: u64 },
    #[error("invalid map.json format: expected \"{RSM_FORMAT}\", got \"{0}\"")]
    InvalidFormat(String),
    #[error("unsupported .rsm version: expected {RSM_VERSION}, got {0}")]
    UnsupportedVersion(u32),
    #[error("invalid image layer {0}: expected PNG data")]
    InvalidPng(&'static str),
    #[error("invalid map data: {0}")]
    Validation(String),
    #[error("unrecognized map format (expected .rkm or .rsm)")]
    UnknownFormat,
}

/// Terrain biome classification for a territory node in `.rsm`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Biome {
    #[default]
    Plains,
    Forest,
    Hills,
    Mountain,
    Desert,
    Urban,
}

impl Biome {
    pub const ALL: &'static [Biome] = &[
        Biome::Plains,
        Biome::Forest,
        Biome::Hills,
        Biome::Mountain,
        Biome::Desert,
        Biome::Urban,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Biome::Plains => "plains",
            Biome::Forest => "forest",
            Biome::Hills => "hills",
            Biome::Mountain => "mountain",
            Biome::Desert => "desert",
            Biome::Urban => "urban",
        }
    }
}

/// Connection type between two territory nodes in `.rsm`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    #[default]
    Land,
    Sea,
    Strait,
    Rail,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Land => "land",
            EdgeKind::Sea => "sea",
            EdgeKind::Strait => "strait",
            EdgeKind::Rail => "rail",
        }
    }
}

/// A single territory node in `map.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RsmNode {
    pub id: String,
    pub nuclei: Vec<[u32; 2]>,
    #[serde(default)]
    pub biome: Biome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Preserves unknown future fields cleanly across round-trips.
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// An undirected connection between two territory nodes in `map.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RsmEdge {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub kind: EdgeKind,
    /// Preserves unknown future fields cleanly across round-trips.
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Self-contained JSON manifest stored as `map.json` inside a `.rsm` archive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RsmManifest {
    pub format: String,
    pub version: u32,
    pub codename: String,
    pub display_name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub flavor: String,
    #[serde(default = "default_availability")]
    pub availability: String,
    #[serde(default = "default_alignment")]
    pub alignment: Alignment,
    #[serde(default = "default_true")]
    pub autogen_title: bool,
    #[serde(default = "default_biomes")]
    pub biomes: Vec<Biome>,
    pub nodes: Vec<RsmNode>,
    pub edges: Vec<RsmEdge>,
    /// Preserves unknown future fields cleanly across round-trips.
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_availability() -> String {
    "AVAILABLE".to_owned()
}

fn default_alignment() -> Alignment {
    Alignment {
        vertical: VerticalAlignment::Bottom,
        horizontal: HorizontalAlignment::Left,
    }
}

fn default_true() -> bool {
    true
}

fn default_biomes() -> Vec<Biome> {
    vec![Biome::Plains, Biome::Forest, Biome::Hills, Biome::Mountain]
}

/// Fully loaded `.rsm` (Rusky Map) archive with manifest and raw PNG layers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RsmMap {
    pub manifest: RsmManifest,
    pub base_layer_png: Vec<u8>,
    pub text_layer_png: Option<Vec<u8>>,
}

impl RsmMap {
    /// Extracts the `RkmMetadata` view used by the existing renderer and `/maps` listing.
    pub fn metadata(&self) -> RkmMetadata {
        RkmMetadata {
            flavor: self.manifest.flavor.clone(),
            availability: self.manifest.availability.clone(),
            alignment: self.manifest.alignment.clone(),
            autogen_title: self.manifest.autogen_title,
        }
    }

    /// Converts into an `RkmMap` so existing renderers, `AdjacencyTable`, and `Game`
    /// work on `.rsm` maps with zero changes.
    pub fn to_rkm_map(&self) -> RkmMap {
        let vertices = self
            .manifest
            .nodes
            .iter()
            .map(|n| Territory {
                id: n.id.clone(),
                nuclei: n.nuclei.iter().map(|&[x, y]| Nucleus { x, y }).collect(),
            })
            .collect();
        let edges = self
            .manifest
            .edges
            .iter()
            .map(|e| Border {
                from: e.a.clone(),
                to: e.b.clone(),
            })
            .collect();
        let checksum_src = serde_json::to_vec(&self.manifest).unwrap_or_default();
        let mut checksum = [0u8; 64];
        let digest = Sha512::digest(&checksum_src);
        checksum.copy_from_slice(digest.as_slice());

        RkmMap {
            codename: self.manifest.codename.clone(),
            display_name: self.manifest.display_name.clone(),
            author: self.manifest.author.clone(),
            vertices,
            edges,
            base_layer_png: self.base_layer_png.clone(),
            text_layer_png: self.text_layer_png.clone(),
            checksum,
        }
    }

    /// Looks up a territory node's biome by territory ID (defaults to `Biome::Plains`).
    pub fn biome_of(&self, territory_id: &str) -> Biome {
        self.manifest
            .nodes
            .iter()
            .find(|n| n.id == territory_id)
            .map(|n| n.biome)
            .unwrap_or(Biome::Plains)
    }

    /// Validates format header, schema version, unique node IDs, edge endpoints, and PNG signatures.
    pub fn validate(&self) -> Result<(), RsmError> {
        validate_manifest(&self.manifest)?;
        if !self.base_layer_png.starts_with(&PNG_SIGNATURE) {
            return Err(RsmError::InvalidPng("base.png"));
        }
        if let Some(ref text_png) = self.text_layer_png {
            if !text_png.starts_with(&PNG_SIGNATURE) {
                return Err(RsmError::InvalidPng("text.png"));
            }
        }
        Ok(())
    }

    /// Writes `map.json`, `base.png`, and optional `text.png` into an unpacked editable folder.
    pub fn write_unpacked(&self, dir: &Path) -> Result<(), RsmError> {
        self.validate()?;
        std::fs::create_dir_all(dir)?;
        let json = serde_json::to_vec_pretty(&self.manifest)?;
        std::fs::write(dir.join("map.json"), json)?;
        std::fs::write(dir.join("base.png"), &self.base_layer_png)?;
        if let Some(ref text_png) = self.text_layer_png {
            std::fs::write(dir.join("text.png"), text_png)?;
        }
        Ok(())
    }

    /// Loads and validates an unpacked folder containing `map.json`, `base.png`, and optional `text.png`.
    pub fn read_unpacked(dir: &Path) -> Result<Self, RsmError> {
        let json_path = dir.join("map.json");
        if !json_path.is_file() {
            return Err(RsmError::MissingEntry("map.json"));
        }
        let base_path = dir.join("base.png");
        if !base_path.is_file() {
            return Err(RsmError::MissingEntry("base.png"));
        }
        let manifest: RsmManifest = serde_json::from_slice(&std::fs::read(json_path)?)?;
        let base_layer_png = std::fs::read(base_path)?;
        let text_path = dir.join("text.png");
        let text_layer_png = if text_path.is_file() {
            Some(std::fs::read(text_path)?)
        } else {
            None
        };
        let map = Self {
            manifest,
            base_layer_png,
            text_layer_png,
        };
        map.validate()?;
        Ok(map)
    }
}

/// Converts a classic `.rkm` map (plus optional sidecar metadata) into a `.rsm` map
/// with default `plains` biomes and `land` edges.
pub fn rsm_from_rkm(rkm: &RkmMap, meta: Option<&RkmMetadata>) -> RsmMap {
    let (flavor, availability, alignment, autogen_title) = match meta {
        Some(m) => (
            m.flavor.clone(),
            m.availability.clone(),
            m.alignment.clone(),
            m.autogen_title,
        ),
        None => (
            "OFFICIAL".to_owned(),
            default_availability(),
            default_alignment(),
            true,
        ),
    };
    let nodes = rkm
        .vertices
        .iter()
        .map(|v| RsmNode {
            id: v.id.clone(),
            nuclei: v.nuclei.iter().map(|n| [n.x, n.y]).collect(),
            biome: Biome::Plains,
            tags: Vec::new(),
            extra: BTreeMap::new(),
        })
        .collect();
    let edges = rkm
        .edges
        .iter()
        .map(|e| RsmEdge {
            a: e.from.clone(),
            b: e.to.clone(),
            kind: EdgeKind::Land,
            extra: BTreeMap::new(),
        })
        .collect();
    RsmMap {
        manifest: RsmManifest {
            format: RSM_FORMAT.to_owned(),
            version: RSM_VERSION,
            codename: rkm.codename.clone(),
            display_name: rkm.display_name.clone(),
            author: rkm.author.clone(),
            flavor,
            availability,
            alignment,
            autogen_title,
            biomes: default_biomes(),
            nodes,
            edges,
            extra: BTreeMap::new(),
        },
        base_layer_png: rkm.base_layer_png.clone(),
        text_layer_png: rkm.text_layer_png.clone(),
    }
}

/// Validates a parsed `RsmManifest`.
pub fn validate_manifest(m: &RsmManifest) -> Result<(), RsmError> {
    if m.format != RSM_FORMAT {
        return Err(RsmError::InvalidFormat(m.format.clone()));
    }
    if m.version != RSM_VERSION {
        return Err(RsmError::UnsupportedVersion(m.version));
    }
    if m.codename.trim().is_empty() {
        return Err(RsmError::Validation("codename must not be blank".into()));
    }
    if m.display_name.trim().is_empty() {
        return Err(RsmError::Validation("displayName must not be blank".into()));
    }
    if m.nodes.is_empty() {
        return Err(RsmError::Validation(
            "map must contain at least one node".into(),
        ));
    }

    let mut ids = BTreeSet::new();
    for node in &m.nodes {
        if node.id.trim().is_empty() {
            return Err(RsmError::Validation("node id must not be blank".into()));
        }
        if !ids.insert(node.id.as_str()) {
            return Err(RsmError::Validation(format!(
                "duplicate node id: {}",
                node.id
            )));
        }
        if node.nuclei.is_empty() {
            return Err(RsmError::Validation(format!(
                "node {} must have at least one nucleus",
                node.id
            )));
        }
    }

    for edge in &m.edges {
        if edge.a == edge.b {
            return Err(RsmError::Validation(format!(
                "self-loop edge on node {}",
                edge.a
            )));
        }
        if !ids.contains(edge.a.as_str()) {
            return Err(RsmError::Validation(format!(
                "edge references unknown node: {}",
                edge.a
            )));
        }
        if !ids.contains(edge.b.as_str()) {
            return Err(RsmError::Validation(format!(
                "edge references unknown node: {}",
                edge.b
            )));
        }
    }
    Ok(())
}

/// Fast metadata-only reader that parses `map.json` from a `.rsm` archive without
/// decompressing `base.png` or `text.png`.
pub fn read_rsm_manifest(bytes: &[u8]) -> Result<RsmManifest, RsmError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let json_bytes = read_zip_entry(&mut archive, "map.json")?;
    let manifest: RsmManifest = serde_json::from_slice(&json_bytes)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Decodes and validates a complete `.rsm` (ZIP) archive.
pub fn decode_rsm(bytes: &[u8]) -> Result<RsmMap, RsmError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let json_bytes = read_zip_entry(&mut archive, "map.json")?;
    let base_layer_png = read_zip_entry(&mut archive, "base.png")?;
    let text_layer_png = match read_zip_entry(&mut archive, "text.png") {
        Ok(b) => Some(b),
        Err(RsmError::MissingEntry(_)) => None,
        Err(e) => return Err(e),
    };
    let manifest: RsmManifest = serde_json::from_slice(&json_bytes)?;
    let map = RsmMap {
        manifest,
        base_layer_png,
        text_layer_png,
    };
    map.validate()?;
    Ok(map)
}

/// Encodes an `RsmMap` into a deterministic standard ZIP archive (`.rsm`).
pub fn encode_rsm(map: &RsmMap) -> Result<Vec<u8>, RsmError> {
    map.validate()?;
    let mut out = Cursor::new(Vec::with_capacity(map.base_layer_png.len() + 4096));
    {
        let mut writer = ZipWriter::new(&mut out);
        let json_opts =
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // PNGs are already compressed, so Stored avoids wasted CPU and speeds decoding.
        let png_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        let manifest_bytes = serde_json::to_vec_pretty(&map.manifest)?;
        writer.start_file("map.json", json_opts)?;
        writer.write_all(&manifest_bytes)?;

        writer.start_file("base.png", png_opts)?;
        writer.write_all(&map.base_layer_png)?;

        if let Some(ref text_png) = map.text_layer_png {
            writer.start_file("text.png", png_opts)?;
            writer.write_all(text_png)?;
        }
        writer.finish()?;
    }
    Ok(out.into_inner())
}

/// Decoded map returned by format-sniffing helpers (`.rkm` or `.rsm`).
#[derive(Clone, Debug)]
pub enum AnyMap {
    Rkm(RkmMap),
    Rsm(RsmMap),
}

impl AnyMap {
    pub fn codename(&self) -> &str {
        match self {
            AnyMap::Rkm(m) => &m.codename,
            AnyMap::Rsm(m) => &m.manifest.codename,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            AnyMap::Rkm(m) => &m.display_name,
            AnyMap::Rsm(m) => &m.manifest.display_name,
        }
    }

    pub fn to_rkm_map(&self) -> RkmMap {
        match self {
            AnyMap::Rkm(m) => m.clone(),
            AnyMap::Rsm(m) => m.to_rkm_map(),
        }
    }

    pub fn metadata(&self) -> Option<RkmMetadata> {
        match self {
            AnyMap::Rkm(_) => None,
            AnyMap::Rsm(m) => Some(m.metadata()),
        }
    }
}

/// Fast metadata-only display name lookup for either `.rsm` or `.rkm` bytes.
pub fn read_any_display_name(bytes: &[u8]) -> Result<Option<String>, RsmError> {
    if bytes.starts_with(&ZIP_SIGNATURE) {
        Ok(Some(read_rsm_manifest(bytes)?.display_name))
    } else if bytes.starts_with(&RKM_SIGNATURE) {
        Ok(crate::read_display_name(bytes)?)
    } else {
        Err(RsmError::UnknownFormat)
    }
}

/// Automatically detects `.rsm` (ZIP) vs classic `.rkm` bytes and decodes accordingly.
pub fn decode_any_map(bytes: &[u8]) -> Result<AnyMap, RsmError> {
    if bytes.starts_with(&ZIP_SIGNATURE) {
        Ok(AnyMap::Rsm(decode_rsm(bytes)?))
    } else if bytes.starts_with(&RKM_SIGNATURE) {
        Ok(AnyMap::Rkm(decode_rkm(bytes)?))
    } else {
        Err(RsmError::UnknownFormat)
    }
}

fn read_zip_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &'static str,
) -> Result<Vec<u8>, RsmError> {
    let entry = match archive.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Err(RsmError::MissingEntry(name)),
        Err(e) => return Err(RsmError::Zip(e)),
    };
    if entry.size() > MAX_RSM_ENTRY_BYTES {
        return Err(RsmError::EntryTooLarge {
            entry: name.to_owned(),
            limit: MAX_RSM_ENTRY_BYTES,
        });
    }
    let mut buf = Vec::with_capacity(entry.size() as usize);
    entry.take(MAX_RSM_ENTRY_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_RSM_ENTRY_BYTES {
        return Err(RsmError::EntryTooLarge {
            entry: name.to_owned(),
            limit: MAX_RSM_ENTRY_BYTES,
        });
    }
    Ok(buf)
}
