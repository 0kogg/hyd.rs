use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use thiserror::Error;

pub mod rsm;

pub use rsm::{
    decode_any_map, decode_rsm, encode_rsm, read_any_display_name, read_rsm_manifest, rsm_from_rkm,
    validate_manifest, AnyMap, Biome, EdgeKind, RsmEdge, RsmError, RsmManifest, RsmMap, RsmNode,
    RSM_FORMAT, RSM_VERSION, ZIP_SIGNATURE,
};

/// Magic 8-byte header shared by all `.rkm` files.
pub const RKM_SIGNATURE: [u8; 8] = [0x83, b'R', b'K', b'M', 0x0D, 0x0A, 0x1A, 0x0A];

/// Maximum single chunk length accepted by the decoder (64 MiB).
const MAX_CHUNK_LEN: usize = 64 * 1024 * 1024;
/// Maximum vertex or edge count accepted to guard against malformed counts.
const MAX_GRAPH_ITEMS: usize = 1_000_000;
/// Maximum nuclei per territory vertex.
const MAX_NUCLEI_PER_VERTEX: usize = 100_000;
/// Maximum identifier string length in bytes.
const MAX_ID_LEN: usize = 1024;

#[derive(Debug, Error)]
pub enum MapError {
    #[error("invalid .rkm signature")]
    InvalidSignature,
    #[error("unexpected end of input while reading {0}")]
    UnexpectedEof(&'static str),
    #[error("chunk {tag} length {len} exceeds limit {limit}")]
    ChunkTooLarge {
        tag: String,
        len: usize,
        limit: usize,
    },
    #[error("count {count} exceeds limit {limit} in {context}")]
    CountTooLarge {
        context: &'static str,
        count: usize,
        limit: usize,
    },
    #[error("invalid UTF-8 in {context}: {source}")]
    InvalidUtf8 {
        context: &'static str,
        #[source]
        source: std::str::Utf8Error,
    },
    #[error("missing required chunk: {0}")]
    MissingChunk(&'static str),
    #[error("duplicate chunk: {0}")]
    DuplicateChunk(String),
    #[error("invalid CKSM chunk length: expected 64, got {0}")]
    InvalidChecksumLength(usize),
    #[error("SHA-512 checksum mismatch")]
    ChecksumMismatch,
    #[error("trailing bytes in chunk {0}: {1} unread")]
    TrailingChunkBytes(&'static str, usize),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Nucleus {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Territory {
    pub id: String,
    pub nuclei: Vec<Nucleus>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Border {
    pub from: String,
    pub to: String,
}

/// Decoded `.rkm` map file (image layers remain raw PNG bytes at this layer).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RkmMap {
    pub codename: String,
    pub display_name: String,
    pub author: String,
    pub vertices: Vec<Territory>,
    pub edges: Vec<Border>,
    pub base_layer_png: Vec<u8>,
    pub text_layer_png: Option<Vec<u8>>,
    pub checksum: [u8; 64],
}

/// Precomputed undirected adjacency table matching `GameUtil.AdjacencyTable` semantics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdjacencyTable {
    pub codename: String,
    neighbors: BTreeMap<String, BTreeSet<String>>,
}

impl AdjacencyTable {
    pub fn from_map(map: &RkmMap) -> Self {
        let mut neighbors: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for vertex in &map.vertices {
            neighbors.entry(vertex.id.clone()).or_default();
        }
        for edge in &map.edges {
            if edge.from == edge.to {
                continue;
            }
            if neighbors.contains_key(&edge.from) && neighbors.contains_key(&edge.to) {
                if let Some(set) = neighbors.get_mut(&edge.from) {
                    set.insert(edge.to.clone());
                }
                if let Some(set) = neighbors.get_mut(&edge.to) {
                    set.insert(edge.from.clone());
                }
            }
        }
        Self {
            codename: map.codename.clone(),
            neighbors,
        }
    }

    pub fn contains(&self, territory_id: &str) -> bool {
        self.neighbors.contains_key(territory_id)
    }

    pub fn neighbors(&self, territory_id: &str) -> Option<&BTreeSet<String>> {
        self.neighbors.get(territory_id)
    }

    pub fn len(&self) -> usize {
        self.neighbors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.neighbors.is_empty()
    }

    pub fn territory_ids(&self) -> impl Iterator<Item = &str> {
        self.neighbors.keys().map(String::as_str)
    }
}

/// Sidecar metadata stored at `res/maps/metadata/<codename>.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RkmMetadata {
    pub flavor: String,
    pub availability: String,
    pub alignment: Alignment,
    pub autogen_title: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Alignment {
    pub vertical: VerticalAlignment,
    pub horizontal: HorizontalAlignment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerticalAlignment {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HorizontalAlignment {
    Left,
    Center,
    Right,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize, context: &'static str) -> Result<&'a [u8], MapError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(MapError::UnexpectedEof(context))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(MapError::UnexpectedEof(context))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u32_be(&mut self, context: &'static str) -> Result<u32, MapError> {
        let bytes = self.read_bytes(4, context)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_utf8(&mut self, len: usize, context: &'static str) -> Result<String, MapError> {
        let bytes = self.read_bytes(len, context)?;
        let s = std::str::from_utf8(bytes)
            .map_err(|source| MapError::InvalidUtf8 { context, source })?;
        Ok(s.to_owned())
    }
}

/// Fast header reader that extracts only `MDNM` without decoding PNG layers or graph data.
pub fn read_display_name(bytes: &[u8]) -> Result<Option<String>, MapError> {
    let mut cursor = Cursor::new(bytes);
    let sig = cursor.read_bytes(RKM_SIGNATURE.len(), "signature")?;
    if sig != RKM_SIGNATURE {
        return Err(MapError::InvalidSignature);
    }

    while cursor.remaining() > 0 {
        let tag = cursor.read_bytes(4, "chunk tag")?;
        let len = cursor.read_u32_be("chunk length")? as usize;
        if len > MAX_CHUNK_LEN {
            return Err(MapError::ChunkTooLarge {
                tag: String::from_utf8_lossy(tag).into_owned(),
                len,
                limit: MAX_CHUNK_LEN,
            });
        }
        let payload = cursor.read_bytes(len, "chunk payload")?;
        if tag == b"MDNM" {
            let s = std::str::from_utf8(payload).map_err(|source| MapError::InvalidUtf8 {
                context: "MDNM",
                source,
            })?;
            return Ok(Some(s.to_owned()));
        }
    }

    Ok(None)
}

/// Decodes a complete `.rkm` file and verifies its SHA-512 `CKSM` chunk.
pub fn decode_rkm(bytes: &[u8]) -> Result<RkmMap, MapError> {
    decode_rkm_inner(bytes, true)
}

/// Decodes a `.rkm` file with optional checksum verification.
pub fn decode_rkm_inner(bytes: &[u8], verify_checksum: bool) -> Result<RkmMap, MapError> {
    let mut cursor = Cursor::new(bytes);
    let sig = cursor.read_bytes(RKM_SIGNATURE.len(), "signature")?;
    if sig != RKM_SIGNATURE {
        return Err(MapError::InvalidSignature);
    }

    let mut codename: Option<String> = None;
    let mut display_name: Option<String> = None;
    let mut author: Option<String> = None;
    let mut vertices: Option<Vec<Territory>> = None;
    let mut edges: Option<Vec<Border>> = None;
    let mut base_layer_png: Option<Vec<u8>> = None;
    let mut text_layer_png: Option<Vec<u8>> = None;
    let mut checksum: Option<[u8; 64]> = None;
    let mut checksum_offset: Option<usize> = None;

    while cursor.remaining() > 0 {
        let chunk_start = cursor.pos;
        let tag_bytes = cursor.read_bytes(4, "chunk tag")?;
        let tag = [tag_bytes[0], tag_bytes[1], tag_bytes[2], tag_bytes[3]];
        let len = cursor.read_u32_be("chunk length")? as usize;
        if len > MAX_CHUNK_LEN {
            return Err(MapError::ChunkTooLarge {
                tag: String::from_utf8_lossy(&tag).into_owned(),
                len,
                limit: MAX_CHUNK_LEN,
            });
        }
        let payload = cursor.read_bytes(len, "chunk payload")?;

        match &tag {
            b"MCNM" => {
                set_once(&mut codename, parse_utf8_chunk(payload, "MCNM")?, "MCNM")?;
            }
            b"MDNM" => {
                set_once(
                    &mut display_name,
                    parse_utf8_chunk(payload, "MDNM")?,
                    "MDNM",
                )?;
            }
            b"MATN" => {
                set_once(&mut author, parse_utf8_chunk(payload, "MATN")?, "MATN")?;
            }
            b"VTCS" => {
                set_once(&mut vertices, parse_vertices(payload)?, "VTCS")?;
            }
            b"EDGS" => {
                set_once(&mut edges, parse_edges(payload)?, "EDGS")?;
            }
            b"MIBS" => {
                set_once(&mut base_layer_png, payload.to_vec(), "MIBS")?;
            }
            b"MITX" => {
                set_once(&mut text_layer_png, payload.to_vec(), "MITX")?;
            }
            b"CKSM" => {
                let arr: [u8; 64] = payload
                    .try_into()
                    .map_err(|_| MapError::InvalidChecksumLength(payload.len()))?;
                set_once(&mut checksum, arr, "CKSM")?;
                checksum_offset = Some(chunk_start);
            }
            _ => {
                // Ignore unknown future chunks safely.
            }
        }
    }

    let checksum = checksum.ok_or(MapError::MissingChunk("CKSM"))?;
    if verify_checksum {
        let offset = checksum_offset.ok_or(MapError::MissingChunk("CKSM"))?;
        let computed = Sha512::digest(&bytes[..offset]);
        if computed.as_slice() != checksum.as_slice() {
            return Err(MapError::ChecksumMismatch);
        }
    }

    Ok(RkmMap {
        codename: codename.ok_or(MapError::MissingChunk("MCNM"))?,
        display_name: display_name.ok_or(MapError::MissingChunk("MDNM"))?,
        author: author.ok_or(MapError::MissingChunk("MATN"))?,
        vertices: vertices.ok_or(MapError::MissingChunk("VTCS"))?,
        edges: edges.ok_or(MapError::MissingChunk("EDGS"))?,
        base_layer_png: base_layer_png.ok_or(MapError::MissingChunk("MIBS"))?,
        text_layer_png,
        checksum,
    })
}

/// Encodes an `RkmMap` to exact upstream `.rkm` format with a trailing SHA-512 `CKSM` chunk.
pub fn encode_rkm(map: &RkmMap) -> Result<Vec<u8>, MapError> {
    let mut out = Vec::with_capacity(map.base_layer_png.len() + 4096);
    out.extend_from_slice(&RKM_SIGNATURE);

    write_chunk(&mut out, b"MCNM", map.codename.as_bytes());
    write_chunk(&mut out, b"MDNM", map.display_name.as_bytes());
    write_chunk(&mut out, b"MATN", map.author.as_bytes());

    let mut vtcs = Vec::new();
    vtcs.extend_from_slice(&(map.vertices.len() as u32).to_be_bytes());
    for v in &map.vertices {
        vtcs.extend_from_slice(&(v.id.len() as u32).to_be_bytes());
        vtcs.extend_from_slice(v.id.as_bytes());
        vtcs.extend_from_slice(&(v.nuclei.len() as u32).to_be_bytes());
        for n in &v.nuclei {
            vtcs.extend_from_slice(&n.x.to_be_bytes());
            vtcs.extend_from_slice(&n.y.to_be_bytes());
        }
    }
    write_chunk(&mut out, b"VTCS", &vtcs);

    let mut edgs = Vec::new();
    edgs.extend_from_slice(&(map.edges.len() as u32).to_be_bytes());
    for e in &map.edges {
        edgs.extend_from_slice(&(e.from.len() as u32).to_be_bytes());
        edgs.extend_from_slice(e.from.as_bytes());
        edgs.extend_from_slice(&(e.to.len() as u32).to_be_bytes());
        edgs.extend_from_slice(e.to.as_bytes());
    }
    write_chunk(&mut out, b"EDGS", &edgs);

    write_chunk(&mut out, b"MIBS", &map.base_layer_png);
    if let Some(ref text_png) = map.text_layer_png {
        write_chunk(&mut out, b"MITX", text_png);
    }

    let digest = Sha512::digest(&out);
    write_chunk(&mut out, b"CKSM", digest.as_slice());
    Ok(out)
}

fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
}

fn set_once<T>(slot: &mut Option<T>, value: T, tag: &str) -> Result<(), MapError> {
    if slot.is_some() {
        return Err(MapError::DuplicateChunk(tag.to_owned()));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_utf8_chunk(payload: &[u8], context: &'static str) -> Result<String, MapError> {
    let s =
        std::str::from_utf8(payload).map_err(|source| MapError::InvalidUtf8 { context, source })?;
    Ok(s.to_owned())
}

fn parse_vertices(payload: &[u8]) -> Result<Vec<Territory>, MapError> {
    let mut cursor = Cursor::new(payload);
    let count = cursor.read_u32_be("VTCS count")? as usize;
    if count > MAX_GRAPH_ITEMS {
        return Err(MapError::CountTooLarge {
            context: "VTCS",
            count,
            limit: MAX_GRAPH_ITEMS,
        });
    }

    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let id_len = cursor.read_u32_be("vertex id len")? as usize;
        if id_len > MAX_ID_LEN {
            return Err(MapError::CountTooLarge {
                context: "vertex id",
                count: id_len,
                limit: MAX_ID_LEN,
            });
        }
        let id = cursor.read_utf8(id_len, "vertex id")?;
        let nuclei_count = cursor.read_u32_be("nuclei count")? as usize;
        if nuclei_count > MAX_NUCLEI_PER_VERTEX {
            return Err(MapError::CountTooLarge {
                context: "nuclei",
                count: nuclei_count,
                limit: MAX_NUCLEI_PER_VERTEX,
            });
        }
        let mut nuclei = Vec::with_capacity(nuclei_count.min(64));
        for _ in 0..nuclei_count {
            let x = cursor.read_u32_be("nucleus x")?;
            let y = cursor.read_u32_be("nucleus y")?;
            nuclei.push(Nucleus { x, y });
        }
        out.push(Territory { id, nuclei });
    }

    if cursor.remaining() > 0 {
        return Err(MapError::TrailingChunkBytes("VTCS", cursor.remaining()));
    }
    Ok(out)
}

fn parse_edges(payload: &[u8]) -> Result<Vec<Border>, MapError> {
    let mut cursor = Cursor::new(payload);
    let count = cursor.read_u32_be("EDGS count")? as usize;
    if count > MAX_GRAPH_ITEMS {
        return Err(MapError::CountTooLarge {
            context: "EDGS",
            count,
            limit: MAX_GRAPH_ITEMS,
        });
    }

    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let a_len = cursor.read_u32_be("edge from len")? as usize;
        if a_len > MAX_ID_LEN {
            return Err(MapError::CountTooLarge {
                context: "edge from id",
                count: a_len,
                limit: MAX_ID_LEN,
            });
        }
        let from = cursor.read_utf8(a_len, "edge from id")?;

        let b_len = cursor.read_u32_be("edge to len")? as usize;
        if b_len > MAX_ID_LEN {
            return Err(MapError::CountTooLarge {
                context: "edge to id",
                count: b_len,
                limit: MAX_ID_LEN,
            });
        }
        let to = cursor.read_utf8(b_len, "edge to id")?;

        out.push(Border { from, to });
    }

    if cursor.remaining() > 0 {
        return Err(MapError::TrailingChunkBytes("EDGS", cursor.remaining()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_maps_dir() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = dir
            .ancestors()
            .nth(2)
            .expect("crates/risk-map must be under workspace root.");
        root.join("res").join("maps")
    }

    #[test]
    fn decodes_all_repo_maps_and_verifies_checksums() {
        let maps_dir = repo_maps_dir();
        let mut count = 0usize;

        for entry in std::fs::read_dir(&maps_dir).expect("read res/maps") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|s| s.to_str()) != Some("rsm") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("read rsm");
            let map = decode_any_map(&bytes)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .to_rkm_map();
            assert!(!map.codename.is_empty());
            assert!(!map.display_name.is_empty());
            assert!(map.base_layer_png.starts_with(b"\x89PNG\r\n\x1a\n"));

            let header_name = read_any_display_name(&bytes).expect("header read");
            assert_eq!(header_name.as_deref(), Some(map.display_name.as_str()));

            let adj = AdjacencyTable::from_map(&map);
            assert_eq!(adj.len(), map.vertices.len());
            count += 1;
        }

        assert!(count == 17, "expected exactly 17 repo maps, got {count}");
    }

    #[test]
    fn europe_counts_and_metadata_match_fixture() {
        let maps_dir = repo_maps_dir();
        let bytes = std::fs::read(maps_dir.join("europe.rsm")).expect("read europe.rsm");
        let map = decode_any_map(&bytes)
            .expect("decode europe.rsm")
            .to_rkm_map();
        assert_eq!(map.codename, "europe");
        assert_eq!(map.display_name, "Europe");
        assert_eq!(map.vertices.len(), 303);
        assert_eq!(map.edges.len(), 742);

        let meta_bytes =
            std::fs::read(maps_dir.join("metadata").join("europe.json")).expect("read europe.json");
        let meta: RkmMetadata = serde_json::from_slice(&meta_bytes).expect("parse metadata");
        assert_eq!(meta.flavor, "OFFICIAL");
        assert_eq!(meta.availability, "AVAILABLE");
        assert_eq!(meta.alignment.vertical, VerticalAlignment::Bottom);
        assert_eq!(meta.alignment.horizontal, HorizontalAlignment::Left);
        assert!(meta.autogen_title);
    }

    #[test]
    fn rejects_bad_signature_and_corrupted_checksum() {
        assert!(matches!(
            decode_rkm(b"NOT_RKM!"),
            Err(MapError::InvalidSignature)
        ));

        let path = repo_maps_dir().join("checkerboard.rsm");
        let bytes = std::fs::read(&path).expect("read checkerboard.rsm");
        let map = decode_any_map(&bytes)
            .expect("decode checkerboard.rsm")
            .to_rkm_map();
        let mut corrupt = encode_rkm(&map).expect("encode rkm");

        if let Some(last) = corrupt.last_mut() {
            *last ^= 0xFF;
        }
        assert!(matches!(
            decode_rkm(&corrupt),
            Err(MapError::ChecksumMismatch)
        ));
    }

    #[test]
    fn encode_rkm_round_trips_checkerboard_and_europe() {
        for name in ["checkerboard.rsm", "europe.rsm"] {
            let bytes = std::fs::read(repo_maps_dir().join(name)).expect("read map");
            let decoded = decode_any_map(&bytes)
                .expect("decode original")
                .to_rkm_map();
            let reencoded = encode_rkm(&decoded).expect("encode");
            let redecoded = decode_rkm(&reencoded).expect("decode reencoded");
            // Check that between decoded and redecoded no field has changed.
            assert_eq!(decoded.codename, redecoded.codename, "codename changed");
            assert_eq!(
                decoded.display_name, redecoded.display_name,
                "display_name changed"
            );
            assert_eq!(decoded.author, redecoded.author, "author changed");
            assert_eq!(decoded.vertices, redecoded.vertices, "vertices changed");
            assert_eq!(decoded.edges, redecoded.edges, "edges changed");
            assert_eq!(
                decoded.base_layer_png, redecoded.base_layer_png,
                "base_layer_png changed"
            );
            assert_eq!(
                decoded.text_layer_png, redecoded.text_layer_png,
                "text_layer_png changed"
            );
            // Source checksum is synthetic (see to_rkm_map()); encode_rkm recomputes CKSM from bytes.
            // coverage is not lost, decode_rkm(&reencoded) succeeding proves the CKSM verifies (lib.rs 331-336)
            assert_eq!(encode_rkm(&redecoded).expect("encode redecoded"), reencoded);
        }
    }

    #[test]
    fn rsm_converts_round_trips_validates_and_unpacks_europe() {
        let maps_dir = repo_maps_dir();
        let rsm_bytes = std::fs::read(maps_dir.join("europe.rsm")).expect("read europe.rsm");
        let bundled = decode_rsm(&rsm_bytes).expect("decode europe.rsm");
        let meta: RkmMetadata =
            serde_json::from_slice(&std::fs::read(maps_dir.join("metadata/europe.json")).unwrap())
                .unwrap();

        let mut rsm = rsm_from_rkm(&bundled.to_rkm_map(), Some(&meta));
        // Mutate a biome, edge kind, tag, and unknown future field to verify round-trip.
        rsm.manifest.nodes[0].biome = Biome::Mountain;
        rsm.manifest.nodes[0].tags.push("coastal".to_owned());
        rsm.manifest.nodes[0]
            .extra
            .insert("futureFlag".to_owned(), serde_json::json!(true));
        rsm.manifest.edges[0].kind = EdgeKind::Sea;

        let encoded = encode_rsm(&rsm).expect("encode rsm");
        assert!(encoded.starts_with(&ZIP_SIGNATURE));

        // Metadata-only peek matches full decode.
        let peeked = read_rsm_manifest(&encoded).expect("peek manifest");
        assert_eq!(peeked.codename, "europe");
        assert_eq!(peeked.nodes.len(), 303);
        assert_eq!(peeked.edges.len(), 742);

        let decoded = decode_rsm(&encoded).expect("decode rsm");
        assert_eq!(decoded, rsm);
        assert_eq!(decoded.biome_of(&rsm.manifest.nodes[0].id), Biome::Mountain);
        assert_eq!(decoded.manifest.edges[0].kind, EdgeKind::Sea);
        assert_eq!(
            decoded.manifest.nodes[0].extra.get("futureFlag"),
            Some(&serde_json::json!(true))
        );

        // Converts back to RkmMap with exact vertex/edge counts and valid adjacency.
        let back = decoded.to_rkm_map();
        assert_eq!(back.vertices.len(), 303);
        assert_eq!(back.edges.len(), 742);
        assert_eq!(AdjacencyTable::from_map(&back).len(), 303);

        // Format sniffer handles both .rkm and .rsm.
        let rkm_bytes = encode_rkm(&rsm.to_rkm_map()).expect("encode rkm for sniffer");
        assert!(matches!(
            decode_any_map(&rkm_bytes).unwrap(),
            AnyMap::Rkm(_)
        ));
        assert!(matches!(decode_any_map(&encoded).unwrap(), AnyMap::Rsm(_)));

        // Unpack / pack directory round-trip.
        let tmp = std::env::temp_dir().join(format!(
            "rusky-rsm-test-{}-{}",
            std::process::id(),
            encoded.len()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        rsm.write_unpacked(&tmp).expect("unpack");
        let repacked = RsmMap::read_unpacked(&tmp).expect("read unpacked");
        assert_eq!(repacked, rsm);
        let _ = std::fs::remove_dir_all(&tmp);

        // Validation catches bad manifest rules.
        let mut bad_ver = rsm.manifest.clone();
        bad_ver.version = 99;
        assert!(matches!(
            validate_manifest(&bad_ver),
            Err(RsmError::UnsupportedVersion(99))
        ));

        let mut dup = rsm.manifest.clone();
        dup.nodes.push(dup.nodes[0].clone());
        assert!(matches!(
            validate_manifest(&dup),
            Err(RsmError::Validation(_))
        ));

        let mut self_loop = rsm.manifest.clone();
        self_loop.edges.push(RsmEdge {
            a: self_loop.nodes[0].id.clone(),
            b: self_loop.nodes[0].id.clone(),
            kind: EdgeKind::Land,
            extra: BTreeMap::new(),
        });
        assert!(matches!(
            validate_manifest(&self_loop),
            Err(RsmError::Validation(_))
        ));
    }
}
