# heydan.risk (`hyd.rs`)

> **BETA:** This Rust version is currently in beta and may still have bugs or rough edges. Please report issues at **[0kogg/hyd.rs/issues](https://github.com/0kogg/hyd.rs/issues)**.

Official instance: [add the bot to your server](https://discord.com/oauth2/authorize?client_id=1573355910762598500) · [GPL-3.0](https://www.gnu.org/licenses/gpl-3.0)

A fork of Riskrieg, rewritten in Rust.

## Documentation

Comprehensive guides are in [`docs/`](docs/README.md): [architecture](docs/architecture.md), [installation & CLI](docs/installation.md), [configuration](docs/configuration.md), [game modes](docs/game-modes.md), [campaign](docs/campaign.md), [Riskgine AI](docs/riskgine.md), [map & palette formats](docs/formats.md), [commands](docs/commands.md), [migration](docs/migration.md), and [development](docs/development.md).

## Install

```bash
cp .env.example .env            # put your DISCORD_TOKEN in it
# or use Java-compatible auth.json:
# mkdir -p res/auth && cp auth.example.json res/auth/auth.json
# maps (17 .rsm + metadata), fonts, images, colors, and lang are already bundled in res/

cargo build --release --locked -p risk-bot
./target/release/risk-bot --init
./target/release/risk-bot --check
```

## Migrate from heydan.risk (Java)

`hyd.rs` reads the exact same `res/` layout, save format, `.rkm` maps, and config JSON files as Java `heydan.risk`.

If you want to keep a separate copy for `hyd.rs`:

```bash
# Preview and validate saves, maps (SHA-512), and configs without writing anything
./target/release/risk-bot --migrate /path/to/heydan.risk --dry-run

# Copy data into this checkout (use --write-env to convert auth.json into .env)
./target/release/risk-bot --migrate /path/to/heydan.risk --write-env

# Verify everything before starting the bot
./target/release/risk-bot --check
```

Flags for `--migrate`:

- `--to <dir>`: destination root (defaults to `RISKRIEG_HOME` / current root)
- `--dry-run`: validate and preview without writing any files
- `--overwrite`: replace existing files in the destination (default skips existing files)
- `--write-env`: write `DISCORD_TOKEN`, `DISCORD_OWNER_IDS`, and `DISCORD_CLIENT_ID` into `<dest>/.env` without printing secret values
- `--skip-auth`: skip copying `res/auth/auth.json` or generating `.env`

Stop the Java `heydan.risk` process before starting `hyd.rs` with the same bot token.

Or reuse the Java `res/` folder in place with no copy:

```bash
RISKRIEG_HOME="/path/to/heydan.risk" ./target/release/risk-bot
```

## Update

```bash
git pull
cargo build --release --locked -p risk-bot
```

Restart your running process or service after rebuilding.

## Run without systemd

```bash
./run.sh                        # Linux / macOS
.\run.ps1                       # Windows (or .\setup.ps1 the first time)
```

Or directly:

```bash
RISKRIEG_HOME="$PWD" ./target/release/risk-bot
```

`RISKRIEG_HOME` decides where `<root>/res/...` is read from. If unset, it checks `./res`, then `../res`. **Keep it consistent**: switching roots makes existing saves look missing.

## Docker (optional)

```bash
cp .env.example .env
# mount your assets under ./data/res
docker compose up -d
```

## Systemd service (optional)

See [systemd/heydan-rs.service](systemd/heydan-rs.service) for a ready-to-edit unit file. Never run the Java and Rust services at the same time with the same bot token and writable `res/saves/`.

## CLI flags

- `risk-bot`: start the bot
- `risk-bot --init`: create `res/` directories and template `config.json` / `auth.json`
- `risk-bot --check`: verify credentials, maps (SHA-512), capital mask, fonts, and locales without connecting
- `risk-bot --migrate <from>`: copy and validate saves, configs, maps, and assets from Java `heydan.risk`
- `risk-bot --help`: show usage and env vars

## Config paths

Relative to `RISKRIEG_HOME` (auto-detects `./res` or `../res` if unset):

| Path | Use |
| --- | --- |
| `.env` or `res/auth/auth.json` | Bot token (`DISCORD_TOKEN`), owner IDs |
| `res/config/bot/config.json` | Global settings |
| `res/config/server/config-<guildId>.json` | Per-server settings |
| `res/config/service/automatic-ping/<guildId>/<channelId>.json` | Turn ping schedules |
| `res/config/riskgine/weights.json` | Checked-in Riskgine weights-only training artifact |
| `res/config/riskgine/last-auto-train.txt` | Local last Monday auto-train date marker |
| `res/config/riskgine/calibration.json` | Local-only RAC hardware calibration cache (never committed) |
| `res/backups/` | Daily save backups |

`/config` and `/services` manage most of these at runtime.

## Riskgine v7.1 training, calibration & evaluator

Riskgine trains locally on eligible finished replays, retained expert recordings, and completed headless self-play games. Human gameplay follows the server's `allowTrainingData` setting. Experts grant separate consent for their contributions. Private research data stays under `res/training/` unless an owner explicitly exports a finished session. Only the weights artifact is intended for source control. See [expert recording and training](RISKGINE_PLAN.md#6-expert-recording-and-continuous-training).

- Owner-only `/train` previews validation loss and only writes `res/config/riskgine/weights.json` when `apply:true` and validation improves.
- A background service automatically attempts training once every **Monday** (local date) and applies improvements to the local weights-only JSON.
- Build and deploy the bot with the updated `res/config/riskgine/weights.json` to activate it. The running evaluator uses weights embedded at build time.
- v7.1 expands the linear evaluator from 10 to 15 tuned features (adding capital defense, chokepoint control, contested reach, border pressure, and weak-enemy bonus) with serde defaults so older v7 artifacts migrate transparently.
- **Hardware auto-calibration (RAC):** the bot benchmarks local evaluator throughput at startup (or via owner-only `/calibrate`), caches only a small numeric profile under `res/config/riskgine/calibration.json`, and scales MCTS budgets/iterations. No hardware identifiers or host details are stored or uploaded.
- **Optional NNUE-style nonlinear evaluator:** a tiny deterministic 1-hidden-layer tanh residual network can be trained from the same consented positions and stored inside the weights-only artifact. Enable it at build time with the `nnue` Cargo feature (`--features nnue`); otherwise, or when the network is missing/disabled/invalid, the linear evaluator is used automatically.
- CLI equivalents: `cargo run --release -p risk-ai -- train [--dir <data-root>] [--apply]` and `cargo run --release -p risk-ai -- calibrate`.

### Optional environment settings

- `RISKRIEG_HOME`: runtime data root (auto-detects `./res` or `../res`).
- `DISCORD_TOKEN`: bot token (overrides `res/auth/auth.json`).
- `DISCORD_OWNER_IDS`: comma-separated owner Discord user IDs.
- `RISKRIEG_UPSTREAM_INVITE`: default community/server invite shown in `/help`. `/config bot` overrides it globally (owner-only).
- `RISKRIEG_UPTIME_KUMA_URL`: full Uptime Kuma push URL. Sends `status=up&msg=OK&ping=0` every 60 seconds. Leave blank to disable.
- `RUST_LOG`: log level filter (default: `info`).

### Round expiry & errors

- Setup rounds with **no players** expire after 2 hours: `"Round ended because no one joined it in 2 hours."`
- Setup rounds with players that are **not started** expire after 2 hours of inactivity: `"Round ended because it was not started after 2 hours."`
- `/create` detects existing rounds (auto-expiring stale ones) and returns plain-English next steps instead of vague errors.

## Develop

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p risk-soak -- .. spike-out
```

Benchmarks and Phase 2 notes: [BENCHMARKS.md](BENCHMARKS.md) and [PHASE0_INVENTORY.md](PHASE0_INVENTORY.md).

## Layout

```text
crates/risk-map/       .rkm codec (SHA-512 verified), metadata, adjacency
crates/risk-core/      game engine (Conquest, Regicide, Brawl), palettes, .rkp, LegacySave
crates/risk-render/    MapRenderTemplate, cosmic-text typography, alliance graph, PNG encode
crates/risk-storage/   RISKRIEG_HOME paths, .env, atomic JSON, ZIP backups, locales
crates/risk-service/   per-game locks, RenderCache, metrics, TurnEmbedUtil formatting
crates/risk-bot/       Serenity + Poise Discord bot (23 commands + background services)
tools/soak/            typography/emoji spike and synthetic benchmark harness
systemd/               heydan-rs.service template
```

Upstream: [0kogg/heydan.risk](https://github.com/0kogg/heydan.risk) (Java, security updates only) · [Riskrieg/core](https://github.com/Riskrieg/core) · [community Discord](https://discord.gg/weU8jYDbW4)
