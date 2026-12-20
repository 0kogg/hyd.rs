# hyd.rs

Native Rust rewrite of [heydan.risk](https://github.com/0kogg/heydan.risk) (Riskrieg fork). [GPL-3.0](https://www.gnu.org/licenses/gpl-3.0)

Built with Serenity, Poise, Tokio, and `cosmic-text`. Keeps existing `.rkm` maps, `.rkp` palettes, JSON saves, and slash commands—plus clearer error messages, 2-hour setup round auto-expiry, and simpler setup.

## Install

```bash
cp .env.example .env            # set DISCORD_TOKEN=... (or use res/auth/auth.json)
# put maps at res/maps/<codename>.rkm and res/maps/metadata/<codename>.json

cargo build --release --locked -p risk-bot
./target/release/risk-bot --init
./target/release/risk-bot --check
```

## Run

```bash
./run.sh                        # Linux / macOS
.\run.ps1                       # Windows (or .\setup.ps1 the first time)
```

Or with Docker:

```bash
cp .env.example .env
# mount your assets under ./data/res
docker compose up -d
```

For systemd, see [systemd/heydan-rs.service](systemd/heydan-rs.service).

## CLI flags

- `risk-bot` — start the bot
- `risk-bot --init` — create `res/` folders and template `config.json` / `auth.json`
- `risk-bot --check` — verify credentials, maps (SHA-512), capital mask, fonts, and locales without connecting
- `risk-bot --help` — show usage and env vars

## Environment & config paths

Data root resolves from `RISKRIEG_HOME`, else `./res`, else `../res`.

| Path | Use |
| --- | --- |
| `.env` or `res/auth/auth.json` | Bot token (`DISCORD_TOKEN`), optional owner IDs |
| `res/config/bot/config.json` | Global settings |
| `res/config/server/config-<guildId>.json` | Per-server settings |
| `res/config/service/automatic-ping/<guildId>/<channelId>.json` | Turn ping schedules |
| `res/backups/` | Daily save backups |

Optional env vars: `RISKRIEG_HOME`, `DISCORD_TOKEN`, `DISCORD_OWNER_IDS`, `RISKRIEG_UPSTREAM_INVITE`, `RISKRIEG_UPTIME_KUMA_URL`, `RUST_LOG`.

## Round expiry & errors

- Setup rounds with **no players** expire after 2 hours: `"Round ended because no one joined it in 2 hours."`
- Setup rounds with players that are **not started** expire after 2 hours of inactivity: `"Round ended because it was not started after 2 hours."`
- `/create` detects existing rounds (auto-expiring stale ones) and gives plain-English next steps instead of vague errors.

## Develop

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p risk-soak -- .. spike-out
```

Upstream reference: [0kogg/heydan.risk](https://github.com/0kogg/heydan.risk) (Java, security updates only) · [Riskrieg/core](https://github.com/Riskrieg/core)
