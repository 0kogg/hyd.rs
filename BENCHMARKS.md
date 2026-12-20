# hyd.rs: Measured Phase 2 Spike & Benchmark Results

Measured on Windows (x86_64-pc-windows-gnu, Rust 1.100.1, `cargo run --release -p risk-soak`).

## Performance Summary

| Workload | Rust (`heydan.rs`) measured | Java historical reference (`FULL_SCAN.md` / `core-patch/README.md`) |
| --- | ---: | ---: |
| `europe.rkm` decode (153 KB, V=303, E=742) | **0.36 ms** | n/a |
| `europe.rkm` adjacency table build | **0.34 ms** | n/a |
| Template build (2360x1480, 14.03 MiB) | **29.28 ms** | n/a |
| `TypographyEngine` init (12 bundled fonts) | **169.26 ms** | n/a |
| Typography spike (7 scripts + color emoji), cold | **12.84 ms** | n/a |
| Typography spike (7 scripts + color emoji), warm (label cache) | **3.22 ms** (332 KiB cache) | n/a |
| Full `europe` conquest render (2360x1480 -> 1600x1003, Lanczos3 + PNG), cold | **71.78 ms** | n/a |
| Full `europe` conquest render, warm p50 / p95 | **75.52 ms / 88.47 ms** | 180-191 ms p95 (synthetic load test) |
| `Game.update(true)` avg over 1,000 ticks | **0.88 us** | 194.37 us (warmed microbenchmark) |
| Output PNG bytes (`europe-conquest.png`, 1600x1003) | **1,153,189 bytes** | n/a |
| Release binary `risk-bot.exe` | **33.93 MiB** | n/a |
| Release binary `risk-soak.exe` | **11.96 MiB** | n/a |

## Phase 2 Typography Spike Visual Verification

Rendered via `cosmic-text 0.12.1` + `swash 0.1.19` with the repository's 12 bundled fonts in `res/font/` plus system fallback on Windows:

| Fixture | Result | Notes |
| --- | --- | --- |
| `German Empire` (Latin) | Pass | Crisp spacing and alignment |
| `Cộng hòa Việt Nam` (Vietnamese) | Pass | All diacritics clean, unclipped |
| `日本帝国` (CJK) | Pass | Fallback clean on both light/dark |
| `الدولة العثمانية` (Arabic RTL) | Pass | Fixed RTL right-alignment offset clipping in `rasterize_label` |
| `भारत` (Indic) | Pass | Clean Devanagari shaping |
| `🏳️‍🌈 Republic` (ZWJ Emoji) | Pass | Full-color rainbow flag rendered (fixed Java2D's `// Doesn't work :/`) |
| `Kingdom of France 🇫🇷` (Flag Emoji) | Partial | Renders `FR` regional indicator text (Windows/Segoe Emoji limitation; Linux/updated `NotoColorEmoji` still needs testing) |

## Verification Gate

- `cargo fmt --all`: clean
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: **0 warnings, 0 errors**
- `cargo test --workspace --offline`: **24/24 passed**
- `cargo check --release --locked --offline -p risk-bot`: **succeeded**
- Original Java codebase: **untouched** except maintenance-only notice in `heydan.risk/README.md`

## Parity Items Closed (Matching Java + Upstream Riskrieg Jars)

- Exact upstream `RkpPalette` presets (`standard16`, `original16`, `desatur8`, `pollen8`, `gothic6`) verified from `com.riskrieg:palette:1.1.0-4.2206`.
- `.rkp` decoder (`decode_rkp_bytes`) matching `com.riskrieg:codec:1.0.0-3.2206` (modern `RkpPalette` JSON + legacy `{ "colorSet": [...] }` JSON).
- `.rkm` encoder (`encode_rkm`) matching `RkmEncoder.java` with SHA-512 round-trip tests on `checkerboard.rkm` and `europe.rkm`.
- Graphical `/alliances graph` PNG renderer (`render_alliance_graph_png`) with circle layout, solid/dashed edges, arrowhead, and 256×144 empty fallback.
- `NameStyleService` Discord REST rollout (`PATCH /guilds/{id}/members/@me`, `CHANGE_NICKNAME` check, 250ms spacing, startup rollout, reset file cleanup).
- `AutomaticPingService` exact `ACTIVE` & `SETUP` reminder embeds and Discord `UNKNOWN_CHANNEL` (`10003`) auto-disable.
- `/addmap` overwrite save-conflict check (up to 1,024 saves) and metadata rollback on publish failure.
- `LocalizationBundles` loader reading `res/lang/command/<cmd>/<cmd>_<locale>.properties`.
- Verified `kickOnServerExit` is also config-only in the Java reference (no `GuildMemberRemove` listener in Java).

## Remaining Live-Environment Checks Before Production Cutover

1. Live Discord dev-guild smoke test of all 23 slash commands (requires a test bot token in `res/auth/auth.json`).
2. `NotoColorEmoji` regional-indicator flag test on the target Linux host.
3. Separate git repository push to `https://github.com/0kogg/hyd.rs` when ready (kept under `heydan-rs/` here without altering `heydan.risk` remotes).
