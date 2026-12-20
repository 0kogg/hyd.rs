# Rusky Formats: `.rsm` and `.rsp` (v1)

Human-readable, easy-to-edit formats for `hyd.rs` / `rusky`. Classic `.rkm` and `.rkp` remain fully supported alongside them.

---

## `.rsm` (Rusky Map) v1

A `.rsm` file is a **standard `.zip` archive** with the extension renamed to `.rsm`. Rename any `.rsm` to `.zip` to inspect or edit it with standard tools.

### Archive Layout

```text
europe.rsm (standard ZIP)
├── map.json     # Deflate-compressed UTF-8 manifest (schema v1)
├── base.png     # Stored (uncompressed) PNG territory base layer
└── text.png     # Optional stored PNG territory label layer
```

`base.png` and `text.png` are stored uncompressed inside the ZIP because PNGs are already compressed. This speeds up decoding and lets tools peek `map.json` without reading image bytes.

### `map.json` Schema

```json
{
  "format": "rsm",
  "version": 1,
  "codename": "europe",
  "displayName": "Europe",
  "author": "Aaron",
  "flavor": "OFFICIAL",
  "availability": "AVAILABLE",
  "alignment": {
    "vertical": "BOTTOM",
    "horizontal": "LEFT"
  },
  "autogenTitle": true,
  "biomes": ["plains", "forest", "hills", "mountain"],
  "nodes": [
    {
      "id": "12F",
      "nuclei": [[1120, 740]],
      "biome": "mountain",
      "tags": ["coastal"]
    }
  ],
  "edges": [
    {
      "a": "12F",
      "b": "11F",
      "kind": "land"
    },
    {
      "a": "10L",
      "b": "1M",
      "kind": "sea"
    }
  ]
}
```

### Fields

- `format`: must be `"rsm"`.
- `version`: must be `1`.
- `codename`: unique map filename stem (no `/`, `\`, or `..`).
- `displayName`: human-readable title shown in Discord and on the map.
- `author`: map creator credit.
- `flavor`: `"OFFICIAL"`, `"COMMUNITY"`, etc.
- `availability`: `"AVAILABLE"`, `"COMING_SOON"`, `"UNLISTED"`, etc.
- `alignment`: panel placement (`vertical`: `"TOP"` | `"MIDDLE"` | `"BOTTOM"`, `horizontal`: `"LEFT"` | `"CENTER"` | `"RIGHT"`).
- `autogenTitle`: whether to draw the map title above the panel.
- `biomes`: list of biomes used on this map.
- `nodes`: array of territory nodes:
  - `id`: unique non-empty territory identifier.
  - `nuclei`: non-empty array of `[x, y]` flood-fill seed pixels on `base.png`.
  - `biome`: `"plains"` (default), `"forest"`, `"hills"`, `"mountain"`, `"desert"`, or `"urban"`.
  - `tags`: optional string tags (for example `"coastal"`, `"capital-spawn"`, `"pass"`).
- `edges`: undirected connections stored once (no duplicate one-way drift):
  - `a`, `b`: distinct node IDs that exist in `nodes`.
  - `kind`: `"land"` (default), `"sea"`, `"strait"`, or `"rail"`.

Unknown extra JSON keys on the manifest, nodes, and edges are preserved automatically on round-trip for forward compatibility with future `Campaign` features.

### Validation Rules

- Archive must contain valid `map.json` and `base.png` (valid PNG signature).
- `text.png`, if present, must have a valid PNG signature.
- Each uncompressed entry is capped at 64 MiB.
- Node IDs must be unique and non-empty, each with at least one `[x, y]` nucleus.
- Edges cannot self-loop and both endpoints must exist in `nodes`.

### CLI Tools

```bash
# Convert a classic .rkm (+ optional metadata/<codename>.json) into .rsm
risk-bot --convert-map res/maps/europe.rkm --out europe.rsm

# Unpack any .rkm or .rsm into an editable folder (map.json + base.png + text.png)
risk-bot --unpack-map res/maps/europe.rkm --out ./europe-edit

# Validate and pack an edited folder back into .rsm
risk-bot --pack-map ./europe-edit --out europe.rsm

# Check all .rkm and .rsm maps in res/maps/
risk-bot --check
```

`hyd.rs` automatically detects `.rsm` (ZIP signature `PK\x03\x04`) vs classic `.rkm` (`\x83RKM\r\n\x1a\n`). When both `<codename>.rsm` and `<codename>.rkm` exist in `res/maps/`, `.rsm` takes priority. External `res/maps/metadata/<codename>.json` still overrides embedded metadata if modified by `/adjustmap`.

---

## `.rsp` (Rusky Palette) v1

A `.rsp` file is plain UTF-8 JSON with hex colors (`#RRGGBB` or `#RGB`).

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

### Fields & Rules

- `format`: must be `"rsp"`.
- `version`: must be `1`.
- `name`: non-empty palette name.
- `author`: optional creator credit.
- `borderColor`, `textColor`, `territoryColor`, `landColor`, `waterColor`, `connectionColor`: optional `#RRGGBB` or `#RGB` defaults.
- `colors`: 2 to 16 unique color entries, each with `order`, non-empty `name`, and `hex`.
- Unknown extra JSON keys are preserved on round-trip.

`hyd.rs` auto-detects `.rsp` vs modern/legacy `.rkp` JSON anywhere custom palettes are accepted.
