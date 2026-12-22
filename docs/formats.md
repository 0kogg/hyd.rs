# Map & Palette Formats

`hyd.rs` reads human-editable **Rusky formats** (`.rsm`, `.rsp`) alongside the classic Java-compatible binary formats (`.rkm`, `.rkp`). Format is auto-detected by signature/content, so maps in any supported format can coexist in `res/maps/`.

## Format overview

| Extension | Format | Storage | Purpose |
|-----------|--------|---------|---------|
| `.rsm` | Rusky Map v1 | ZIP archive | Map topology + base/label PNGs + JSON manifest |
| `.rkm` | Classic Riskrieg Map | Binary chunks + SHA-512 | Legacy Java map format (fully supported) |
| `.rsp` | Rusky Palette v1 | UTF-8 JSON | Human-editable palette |
| `.rkp` | Classic Riskrieg Palette | JSON | Legacy Java palette (modern & legacy JSON forms) |

## `.rsm` (Rusky Map) v1

A `.rsm` file is a **standard ZIP archive** with the extension renamed. Rename it to `.zip` to inspect or edit with any standard tool.

```text
europe.rsm (standard ZIP)
├── map.json     # Deflate-compressed UTF-8 manifest (schema v1)
├── base.png     # Stored (uncompressed) PNG territory base layer
└── text.png     # Optional stored PNG territory label layer
```

PNG entries are stored uncompressed because they are already compressed — this speeds decoding and lets tools peek at `map.json` without reading image bytes.

### `map.json` schema

```json
{
  "format": "rsm",
  "version": 1,
  "codename": "europe",
  "displayName": "Europe",
  "author": "Aaron",
  "flavor": "OFFICIAL",
  "availability": "AVAILABLE",
  "alignment": { "vertical": "BOTTOM", "horizontal": "LEFT" },
  "autogenTitle": true,
  "biomes": ["plains", "forest", "hills", "mountain"],
  "nodes": [
    { "id": "12F", "nuclei": [[1120, 740]], "biome": "mountain", "tags": ["coastal"] }
  ],
  "edges": [
    { "a": "12F", "b": "11F", "kind": "land" },
    { "a": "10L", "b": "1M", "kind": "sea" }
  ]
}
```

**Fields:**

- `format`: must be `"rsm"`; `version`: must be `1`.
- `codename`: unique filename stem (no `/`, `\`, or `..`).
- `displayName`: title shown in Discord and on the map; `author`: creator credit.
- `flavor`: `"OFFICIAL"`, `"COMMUNITY"`, etc.; `availability`: `"AVAILABLE"`, `"COMING_SOON"`, `"UNLISTED"`, etc.
- `alignment`: panel placement — `vertical`: `TOP`/`MIDDLE`/`BOTTOM`, `horizontal`: `LEFT`/`CENTER`/`RIGHT`.
- `autogenTitle`: whether to draw the map title above the panel.
- `biomes`: biomes used on the map.
- `nodes`: each has a unique non-empty `id`, a non-empty array of `[x, y]` flood-fill seed pixels (`nuclei`) on `base.png`, a `biome` (`plains` default, `forest`, `hills`, `mountain`, `desert`, `urban`), and optional `tags` (e.g. `coastal`, `capital-spawn`, `pass`).
- `edges`: undirected connections stored once — `a`/`b` are distinct existing node IDs; `kind` is `land` (default), `sea`, `strait`, or `rail`.

Unknown extra JSON keys on manifests, nodes, and edges are **preserved on round-trip** for forward compatibility with Campaign features.

**Validation rules:** archive must contain valid `map.json` and `base.png` (and `text.png` if present) with valid PNG signatures; each uncompressed entry ≤ 64 MiB; node IDs unique/non-empty with ≥1 nucleus; edges cannot self-loop and endpoints must exist.

### Map CLI tools

```bash
# Convert a classic .rkm (+ optional metadata/<codename>.json) into .rsm
risk-bot --convert-map res/maps/europe.rkm --out europe.rsm

# Unpack any .rkm or .rsm into an editable folder
risk-bot --unpack-map res/maps/europe.rkm --out ./europe-edit

# Validate and pack an edited folder back into .rsm
risk-bot --pack-map ./europe-edit --out europe.rsm

# Check all .rkm and .rsm maps in res/maps/
risk-bot --check
```

`hyd.rs` detects `.rsm` by ZIP signature `PK\x03\x04` and `.rkm` by `\x83RKM\r\n\x1a\n`. When both `<codename>.rsm` and `<codename>.rkm` exist, **`.rsm` wins**. External `res/maps/metadata/<codename>.json` still overrides embedded metadata if modified by `/adjustmap`.

## `.rsp` (Rusky Palette) v1

Plain UTF-8 JSON with hex colors (`#RRGGBB` or `#RGB`):

```json
{
  "format": "rsp",
  "version": 1,
  "name": "Default-16",
  "borderColor": "#744F28",
  "textColor": "#744F28",
  "territoryColor": "#E0DBE3",
  "landColor": "#C8B7AD",
  "waterColor": "#C0A392",
  "connectionColor": "#947D6F",
  "colors": [
    { "order": 0, "name": "Salmon", "hex": "#FF8C96" },
    { "order": 1, "name": "Lavender", "hex": "#9B78BE" }
  ]
}
```

- `format` must be `"rsp"`, `version` must be `1`, `name` non-empty.
- `author` optional; the six color defaults are optional `#RRGGBB`/`#RGB` values.
- `colors`: 2–16 unique entries with `order`, non-empty `name`, and `hex`.
- Unknown keys are preserved on round-trip.

`.rsp` is auto-detected against modern/legacy `.rkp` JSON anywhere custom palettes are accepted (`/create file:`, `/palette file:`).

## `.rkm` (classic binary map)

All 17 bundled legacy maps validated with SHA-512. Layout:

1. **Signature (8 bytes)**: `83 52 4B 4D 0D 0A 1A 0A` (`\x83RKM\r\n\x1a\n`).
2. **Chunks**: repeated `tag: [u8;4]`, `len: u32 (big-endian)`, `payload: [u8; len]`:

| Tag | Payload |
|-----|---------|
| `MCNM` | UTF-8 map codename (e.g. `europe`) |
| `MDNM` | UTF-8 display name (e.g. `Europe`) |
| `MATN` | UTF-8 author name (e.g. `Aaron`) |
| `VTCS` | `vertex_count: u32 BE`, then per vertex: `id_len: u32 BE`, `id` UTF-8, `nucleus_count: u32 BE`, then per nucleus `x: u32 BE`, `y: u32 BE` |
| `EDGS` | `edge_count: u32 BE`, then per edge `a_len: u32 BE`, `a`, `b_len: u32 BE`, `b` (UTF-8) |
| `MIBS` | Raw PNG bytes (base layer) |
| `MITX` | Raw PNG bytes (text layer) |
| `CKSM` | 64 raw bytes = SHA-512 of all file bytes from offset 0 up to the CKSM chunk offset (includes the signature) |

All 17 maps use the exact chunk order `MCNM, MDNM, MATN, VTCS, EDGS, MIBS, MITX, CKSM`. Smallest: `checkerboard.rkm` (10,339 bytes, V=64, E=112); largest: `europe.rkm` (153,008 bytes, V=303, E=742).

Sidecar metadata (`res/maps/metadata/<codename>.json`): `{ flavor, availability, alignment: { vertical, horizontal }, autogenTitle }`.

## `.rkp` (classic palette)

The decoder `decode_rkp_bytes` matches the upstream Java codec and accepts both modern `RkpPalette` JSON and legacy `{ "colorSet": [...] }` JSON. Exact upstream presets are bundled: `standard16` (Default-16), `original16`, `desatur8`, `pollen8`, `gothic6`.

## Rendering constraints

Rendered map images target **1600 px width** using Lanczos3 downscaling. A golden hash (`[width BE][height BE][ARGB row pixels]` → SHA-256) guards the renderer in tests. Typography uses the 12 bundled fonts in `res/font/` via `cosmic-text`, with a label cache that makes warm typography ~4× faster than cold.
