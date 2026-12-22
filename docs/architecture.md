# Architecture

This document describes how `hyd.rs` is organized: the workspace crates, what each one owns, and how a Discord interaction flows through the system.

## Workspace layout

`hyd.rs` is a Cargo workspace (`edition 2021`, `GPL-3.0-or-later`, version `0.1.0`) with seven library/binary crates plus a benchmark tool:

```text
crates/
├── risk-map/       # Map codecs & topology (.rkm, .rsm), biomes, adjacency
├── risk-core/      # Game engine, game modes, palettes, saves, Campaign state
├── risk-render/    # Map/typography/alliance-graph rendering, PNG encoding
├── risk-storage/   # Paths, .env, config structs, atomic writes, backups, replays
├── risk-service/   # Per-game locking, render cache, metrics, embed formatting
├── risk-bot/       # Serenity + Poise Discord bot (CLI, commands, services)
└── risk-ai/        # Riskgine engine (search, eval, dice LUT, training, NNUE)
tools/
└── soak/           # Typography/emoji spike + synthetic benchmark harness
```

The workspace resolves dependencies from a single `[workspace.dependencies]` table (serde, serde_json, tokio, tracing, image, cosmic-text, sha2, zip, thiserror, rand, chrono, uuid, lru, png). Release builds use `opt-level = 3`, `lto = "thin"`, and `codegen-units = 1`.

## Crate responsibilities

### `risk-map` — map codecs and topology
Owns all map file formats and geometry-independent adjacency:

- **`.rkm` codec**: the legacy binary format shared with Java (magic `83 52 4B 4D 0D 0A 1A 0A`, chunk-based, SHA-512 checksum). Decoder enforces limits (64 MiB chunks, 1,000,000 graph items, 100,000 nuclei per vertex, 1024-byte IDs).
- **`.rsm` codec** (`rsm` module): ZIP-based Rusky Map v1 (`map.json`, `base.png`, optional `text.png`), with `decode_any_map`, `rsm_from_rkm`, `encode_rsm`, manifest validation, and unpacked-directory round-tripping.
- **Biomes and edge kinds**: `Biome` (`plains`, `forest`, `hills`, `mountain`, `desert`, `urban`) and `EdgeKind` (`land`, `sea`, `strait`, `rail`).
- **Adjacency**: builds neighbor lookups from nodes/edges, used by both the engine and renderer.

`AnyMap` is the decoded union (`Rsm(RsmMap)` or `Rkm(RkmMap)`); `hyd.rs` auto-detects format by signature and prefers `.rsm` over `.rkm` when both exist.

### `risk-core` — game engine
The rules engine, fully independent of Discord:

- `game`: `Game` state machine (`Setup` → `Active` → `Ended`), players/nations/claims/alliances, the four game modes, turn order, save/load (`LegacySave` JSON, Java-compatible), `LegacyInstant`, `StringId`, and feature flags.
- `campaign`: all opt-in Campaign state and mechanics (supply BFS, economy, settlers, buildings, tech tree, strikes, nukes, espionage, rails). Extra state lives in `LegacySave.extra["campaign"]` so classic saves stay byte-compatible.
- `legacy`: Java-compatible JSON structures (`LegacySave`, `LegacyPalette`, `LegacyColor`, save fixtures).
- `palettes`: built-in presets (`default16`, `original16`, `desatur8`, `pollen8`, `gothic6`) and `.rkp` parsing.

No I/O or async runtime lives here — everything is pure state transformation, which makes it reusable by `risk-ai` for headless simulation.

### `risk-ai` — Riskgine engine
A pure Rust library with zero Discord dependencies; reuses `risk-core` and `risk-map` directly. Modules:

- `board`: `FastBoard` (dense `u16`-indexed ownership + Zobrist hashing), `Bitset`, `EvalState`/`EvalKey`, campaign caches.
- `dice_lut`: exact precomputed win-probability table for arbitrary dice counts/sides.
- `eval`: classical evaluator (15 features in v7.1), `NNUE`-style optional evaluator, weight artifacts.
- `mcts` / `search`: time-budgeted multi-player MCTS with beam-pruned move generation, transposition tables, and iterative deepening.
- `calibration`: local hardware auto-calibration (RAC) caching a small numeric profile.
- `train`: `train_from_paths` shared by `/train`, the Monday job, and the CLI.
- `nnue`, `train`: optional nonlinear evaluation and self-play/training datasets.

### `risk-render` — visualization
- `template`: `MapRenderTemplate` (precomputed base layer, capital masks, tints) built once per map.
- `typography`: `TypographyEngine` using `cosmic-text` + `swash` over 12 bundled fonts; `LabelCache` for warm renders; RTL/Indic/CJK/emoji fixtures.
- `view`: dynamic game UI, palette display, campaign badges/icons, rails.
- `graph`: alliance graph PNG renderer.
- `eval_graph`: Riskgine evaluation bar/graph overlay.
- `campaign_icons`: badge and rail drawing.
- `encode`: PNG encoding, Lanczos3 downscale to 1600 px width, golden-pixel hash used by tests.

### `risk-storage` — persistence and configuration
- `paths`: `DataPaths` resolves `RISKRIEG_HOME` (auto-detects `./res` or `../res`) and every config/save/map/backups path.
- `env`: `.env` loader that does not override already-set variables.
- `configs`: `AuthConfig`, `BotConfig`, `ServerConfig`, `AutomaticPingConfig`, `Interval`, `NameStyleConfig`, player color files.
- `atomic`: `read_json`, `write_json_atomic`, `write_bytes_atomic` (temp-file + rename).
- `backup`: daily ZIP backups with retention (default 7).
- `migrate`: `migrate_from_java` with `MigrateOptions`/`MigrateReport`.
- `replays`: 7-day compact match replays, expert recordings, retention/pruning.
- `bundles`: localization from `res/lang/command/<cmd>/<cmd>_<locale>.properties`.

### `risk-service` — application service layer
- `service`: `GameService` owns `DataPaths`, per-game `tokio::Mutex` locks, a `MapBundle` cache, and `RenderCache` (bounded LRU by entries and bytes).
- `parse`: input parsing for colors, hex codes, territories/ranges, feature flags, game modes, enable strings, and trusted attachment URLs.
- `messages`: `build_turn_embed` plus summary formatters that exactly match the Java wording.
- `metrics`: counters for render hits/misses/evictions, lock acquisitions, and render p95.

### `risk-bot` — Discord interface
- `main.rs`: CLI dispatch (`--init`, `--check`, `--migrate`, `--convert-map`, `--unpack-map`, `--pack-map`, `--help`), auth loading, Poise framework setup, global command registration, graceful Ctrl-C shutdown.
- `state.rs`: `BotState` (service, auth, owners, HTTP client, localization, calibration, `AnalysisQueue` bounded FIFO gate for CPU-heavy Riskgine jobs, uptime/uptime-kuma settings).
- `commands/`: nine modules — `general`, `setup`, `game`, `alliances`, `admin`, `campaign`, `expert`, `replays`, `bot_ai`.
- `services.rs`: background tasks (automatic pings, setup-round expiry, replay pruning, expert recovery, name-style rollout, daily backups, Uptime Kuma heartbeat, Monday auto-train, metrics).

## Data flow

### A slash command (e.g. `/claim`)
```text
Discord interaction
  → Serenity gateway → Poise command handler
  → guild_and_channel() derives (guild_id, channel_id)
  → GameService.game_lock(gid, cid)   // serialize per-game mutations
  → GameService.load_json() → risk-core LegacySave/Game
  → risk-core rules + (Campaign module if enabled)
  → GameService.commit_game() (atomic JSON write + expert action capture)
  → render cache lookup → risk-render MapRenderTemplate + TypographyEngine
  → PNG bytes → Discord followup embed + attachment
  → Riskgine analysis job (optional, via bounded AnalysisQueue) edits the same message
```

Every game is keyed by `(guild_id, channel_id)`. A per-game mutex guarantees that concurrent interactions in the same channel cannot corrupt a save; blocking disk I/O and CPU-heavy rendering/training are pushed to `spawn_blocking` so the async executor stays responsive.

### Rendering path
`GameService.render_game` looks up a `RenderCacheKey`. On a miss it builds/reuses a `MapRenderTemplate` for the map, draws dynamic UI (claims, borders, campaign icons) via `risk-render`, rasterizes labels through the `TypographyEngine` (warm cache makes repeat renders ~3 ms vs ~13 ms cold), then encodes and downscales to PNG.

### Persistence layout
All state is file-based under `RISKRIEG_HOME`. Saves are Java-compatible JSON, written atomically. Because the Java version reads the same layout, migration is a copy/validate operation rather than a format conversion (see [Migration](migration.md)).

## Design principles

1. **Java parity first.** Config JSON field names, save schema, embed wording, and reminder messages match `heydan.risk` byte-for-byte where it matters; compatibility aliases are pervasive.
2. **Pure core, impure shell.** All rules live in `risk-core` and `risk-ai` with no I/O; Discord, disk, and time live in the outer crates.
3. **Opt-in expansions.** Campaign and Analysis are feature flags on a game; classic games carry no extra state.
4. **Privacy by default.** Expert recordings and training data require explicit consent; public analysis never sees hidden Campaign information.
5. **Graceful degradation.** Missing optional hardware calibration, NNUE weights, or Uptime Kuma config simply disables that feature; the bot keeps running.
