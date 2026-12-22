# Development

This page covers building, testing, and contributing to `hyd.rs`. The project is GPL-3.0-or-later; see `LICENSE`.

## Prerequisites

- Stable Rust toolchain with Edition 2021 support (`rustc`, `cargo`).
- A Discord bot token for live smoke tests (not required for unit tests).

## Workspace builds

```bash
# Build the bot (release, locked dependencies)
cargo build --release --locked -p risk-bot

# Optional: enable the NNUE evaluator at build time
cargo build --release --locked -p risk-bot --features nnue

# Run the bot from source
cargo run --release -p risk-bot

# CLI-equivalent tools
cargo run --release -p risk-ai -- train [--dir <data-root>] [--apply]
cargo run --release -p risk-ai -- calibrate
cargo run --release -p risk-ai -- selfplay --record --map malta --games 24 --players 4 --seed 42
```

The workspace members are `risk-map`, `risk-core`, `risk-ai`, `risk-render`, `risk-storage`, `risk-service`, `risk-bot`, and `tools/soak`.

## Quality gates

Run the same checks used during development:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --release --locked -p risk-bot
```

The verified baseline (Windows x86_64, Rust 1.100.1) reports **0 clippy warnings**, **24/24 tests passing**, and a clean release check. Offline builds work with `--offline` once dependencies are cached.

## Soak / benchmark harness

`tools/soak` is a typography/emoji spike and synthetic benchmark harness:

```bash
cargo run --release -p risk-soak -- .. spike-out
```

Measured results (from `BENCHMARKS.md`) include:

| Workload | Rust measurement |
|----------|------------------:|
| `europe.rkm` decode (153 KB, V=303, E=742) | 0.36 ms |
| Adjacency table build | 0.34 ms |
| Template build (2360×1480) | 29.28 ms |
| `TypographyEngine` init (12 fonts) | 169.26 ms |
| Typography spike, cold / warm | 12.84 ms / 3.22 ms |
| Full `europe` render, cold | 71.78 ms |
| Full render warm p50 / p95 | 75.52 ms / 88.47 ms |
| `Game.update(true)` avg over 1,000 ticks | 0.88 µs |
| Release `risk-bot` binary | 33.93 MiB |

## Repository map

```text
crates/risk-map/       .rkm codec (SHA-512 verified), .rsm ZIP format, adjacency, biomes
crates/risk-core/      game engine (Conquest, Regicide, Brawl, Blitzkrieg), Campaign, palettes, LegacySave
crates/risk-render/    MapRenderTemplate, cosmic-text typography, alliance graph, PNG encode
crates/risk-storage/   RISKRIEG_HOME paths, .env, atomic JSON, ZIP backups, locales, replays
crates/risk-service/   per-game locks, RenderCache, metrics, TurnEmbed formatting
crates/risk-bot/       Serenity + Poise bot (39 commands + background services)
crates/risk-ai/        Riskgine engine (MCTS, dice LUT, eval, NNUE, calibration, training)
tools/soak/            typography/emoji spike and synthetic benchmark harness
systemd/               heydan-rs.service template
res/                   bundled maps, fonts, colors, palettes, images, locales, configs
docs/                  this documentation set
```

Key source files:

- `crates/risk-bot/src/main.rs` — CLI dispatch, Poise framework, command registration.
- `crates/risk-bot/src/commands/` — nine command modules.
- `crates/risk-bot/src/services.rs` — background tasks.
- `crates/risk-bot/src/state.rs` — `BotState` and the `AnalysisQueue`.
- `crates/risk-service/src/service.rs` — `GameService`, locking, render cache.
- `crates/risk-core/src/lib.rs` — engine, campaign, legacy, palettes modules.

## Design constraints to preserve

1. **Java parity**: config field names, save schema, and embed wording must stay compatible; use serde aliases rather than renaming.
2. **Pure core**: keep rules in `risk-core`/`risk-ai` free of I/O and async so headless simulation works.
3. **Opt-in features**: Campaign/Analysis state must remain additive (`LegacySave.extra["campaign"]`).
4. **Privacy**: expert recordings and training require consent; public analysis never sees hidden Campaign data.
5. **Atomic writes**: always use `write_json_atomic`/`write_bytes_atomic` for config/save changes.
6. **Bounded CPU work**: route Riskgine jobs through `AnalysisQueue` and push blocking I/O to `spawn_blocking`.

## Adding a command

1. Implement the command in the appropriate module under `crates/risk-bot/src/commands/` with `#[poise::command(slash_command, guild_only)]` and a doc comment (becomes the description).
2. Use `guild_and_channel(ctx)` to derive the game key, acquire `service.game_lock(&gid, &cid)`, then load/mutate/commit through `GameService`.
3. Register it in the `commands: vec![...]` in `main.rs`.
4. Add localization files under `res/lang/command/<cmd>/` if needed.
5. Run the quality gates above and smoke-test in a Discord dev guild.

## Verification checklist before release

- `cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, release `cargo check` all clean.
- `risk-bot --check` passes with bundled assets.
- Live Discord dev-guild smoke test of all commands.
- `NotoColorEmoji` regional-indicator flag rendering verified on the target Linux host.
- Golden map-render hash still matches (`res/.../golden/map-render.sha256`).

See `ROADMAP.md` for planned features (`.rss` scenarios, community catalog, mobile badge tuning) and `BENCHMARKS.md` / `PHASE0_INVENTORY.md` for the port's verification history.
