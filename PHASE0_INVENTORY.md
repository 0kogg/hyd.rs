# Phase 0 — Verified Baseline Inventory

- **Reference repository:** `d:\Projects\heydan.risk`
- **Reference commit:** `4e33c8798fab63d855fe2e3b5b5ac24a5904bf66`
- **Java / Gradle stack:** Java 21, JDA `5.0.0-beta.20`, Jackson `2.16.0`, OkHttp `4.12.0`, JGraphT `1.5.2`, `io.github.aaronjyoder:fill:1.0.0-0.2206`
- **Upstream Riskrieg artifacts:** `com.riskrieg:core:3.0.0-4.2206-beta` (locally patched via `core-patch/`), `map:1.0.0-2.2206`, `palette:1.1.0-4.2206`, `codec:1.0.0-3.2206`
- **Bot version:** `2.0.0-0.2403`
- **License:** GPL-3.0-or-later (`LICENSE`)
- **Data root override:** `RISKRIEG_HOME` env var (or `-Driskrieg.home`)

## 1. Registered Commands (23)

From `src/main/java/com/riskrieg/bot/Main.java`:

| Category | Commands |
| --- | --- |
| General | `Ping`, `Help`, `Maps` |
| Setup | `Create`, `Join`, `MapSelect`, `Start` |
| Running | `ClaimCommand`, `Skip`, `Turn`, `Palette`, `Stats` |
| Alliances | `Ally`, `Unally`, `ListAlliances` |
| Lifecycle / Moderation | `Leave`, `Kick`, `End` |
| Admin / Owner | `AddMap`, `AdjustMap`, `NameStyle`, `AdjustConfig`, `Services` |

(`ChangeName` is commented out in `Main.java`.)

## 2. Background Services (4)

- `AutomaticPingService`
- `SaveBackupService`
- `UptimeKumaService`
- `NameStyleService`

## 3. Core Patch Scope (`core-patch/`)

Replaces 5 upstream classes + 1 package-private helper in `com.riskrieg:core:3.0.0-4.2206-beta`:
- `GameUtil.java` — bounded L1/L2 adjacency cache, direct-loop `territoryIsClaimed` / `territoryIsOfType`
- `Nation.java` — single-pass claim/neighbor/claimable lookups
- `Conquest.java`, `Regicide.java`, `Brawl.java`, `ModeSupport.java` — read-only `allianceStatus()`, single-pass `update(boolean)` defeated/stalemate checks, `ThreadLocalRandom` capital relocation

## 4. Bundled Fonts & Exact Renderer Usage

All fonts are **already bundled** in `res/font/` and registered at startup by `Main.registerFonts()`:

| Surface | Primary Font | Fallback Font | Size Range |
| --- | --- | --- | --- |
| Color list (`GameView`) | `Raleway` Bold (`Raleway-SemiBold.ttf`) | `Noto Mono` Bold (`NotoMono-Regular.ttf`) | 12–15 pt |
| Player name list (`GameView`) | `Open Sans` Plain (`OpenSans-Regular.ttf`) | `Noto Sans` Plain (`NotoSans-Regular.ttf`) | 14–26 pt |
| Map title (`GameView`) | `Spectral` Plain (`Spectral-Regular.ttf`) | `Noto Serif` Plain (`NotoSerif-Regular.ttf`) | 14–26 pt |
| Color emoji (`ImageUtil`) | `Noto Color Emoji` (`NotoColorEmoji.ttf`, 7.3 MB) | OS `Serif` | dynamic |

**Notable finding:** `ImageUtil.java:47` explicitly comments `// Doesn't work :/` on `COLOR_EMOJI_FONT`. The Rust `cosmic-text` + `swash` spike should test the repo's existing `res/font/noto-color-emoji/NotoColorEmoji.ttf` directly.

## 5. Verified `.rkm` Binary Format (17/17 Maps Validated)

Every file in `res/maps/*.rkm` passed end-of-file alignment and SHA-512 checksum verification:

1. **Signature (8 bytes):** `83 52 4B 4D 0D 0A 1A 0A` (`\x83RKM\r\n\x1a\n`)
2. **Chunks:** repeated `tag: [u8; 4]`, `len: u32 (big-endian)`, `payload: [u8; len]`:
   - `MCNM` — UTF-8 map codename (e.g. `europe`)
   - `MDNM` — UTF-8 display name (e.g. `Europe`)
   - `MATN` — UTF-8 author name (e.g. `Aaron`)
   - `VTCS` — `vertex_count: u32 BE`, then per vertex: `id_len: u32 BE`, `id: UTF-8`, `nucleus_count: u32 BE`, then per nucleus: `x: u32 BE`, `y: u32 BE`
   - `EDGS` — `edge_count: u32 BE`, then per edge: `a_len: u32 BE`, `a: UTF-8`, `b_len: u32 BE`, `b: UTF-8`
   - `MIBS` — raw PNG bytes (base layer; `europe.rkm` is `2360 × 1480`, indexed 4-bit PNG)
   - `MITX` — raw PNG bytes (text layer; `europe.rkm` is `2360 × 1480`, indexed 8-bit PNG)
   - `CKSM` — 64 raw bytes = `SHA-512(file_bytes[0..cksm_chunk_offset])` (includes 8-byte signature)

All 17 maps use the exact chunk order `MCNM,MDNM,MATN,VTCS,EDGS,MIBS,MITX,CKSM`:
- Smallest: `checkerboard.rkm` (10,339 bytes, V=64, E=112)
- Largest: `europe.rkm` (153,008 bytes, V=303, E=742)

## 6. Sidecar Metadata & Save Fixture

- `res/maps/metadata/<codename>.json`: `{ flavor, availability, alignment: { vertical, horizontal }, autogenTitle }`
- `src/test/resources/fixtures/conquest.json`: legacy Jackson save schema with `identifier`, `constants`, `palette` (`sortedColorSet`), `creationTime` / `updatedTime` (`{ seconds, nanos }`), `phase`, `mapCodename`, `players`, `nations`, `claims`, `alliances`, `featureFlags`, and polymorphic `type`.
- Output image target width in `RiskriegUtil`: `1280` px (successive half-size + bicubic downscale).
- Golden hash guard: `src/test/resources/golden/map-render.sha256` (SHA-256 of `[width BE][height BE][ARGB row pixels]`).

## 7. Toolchain Status

- `rustc` / `cargo` are **not yet installed** on this machine.
- `winget` is available (`Rustlang.Rustup`).
- Once installed, run `cargo test --workspace` inside `heydan-rs/`.
