# Installation & CLI

`hyd.rs` is a Rust rewrite of the Java `heydan.risk` Discord bot. This page covers building, running, and the command-line interface. The project is **BETA** — report issues at [0kogg/hyd.rs/issues](https://github.com/0kogg/hyd.rs/issues).

> The official instance can be added with [this invite link](https://discord.com/oauth2/authorize?client_id=1573355910762598500).

## Prerequisites

- Rust toolchain (stable; `rustc`/`cargo`) with Edition 2021 support.
- A Discord application with a bot token.
- An optional server to host it; a ready-to-edit systemd unit is included at `systemd/heydan-rs.service`.

## Quick start

```bash
git clone https://github.com/0kogg/hyd.rs
cd hyd.rs

# Configure credentials
cp .env.example .env            # put your DISCORD_TOKEN in it
# or use the Java-compatible auth.json:
# mkdir -p res/auth && cp auth.example.json res/auth/auth.json

# Build and verify
cargo build --release --locked -p risk-bot
./target/release/risk-bot --init
./target/release/risk-bot --check

# Run
./target/release/risk-bot
```

Maps (17 `.rsm` + metadata), fonts, images, palettes, and locales are already bundled in `res/`, so a fresh checkout is playable once a token is configured.

`--init` creates the required `res/` directories and template `config.json` / `auth.json`. `--check` validates credentials, maps (SHA-512), the capital mask, bundled fonts, and locales **without connecting to Discord** — run it after any change to `res/`.

## Running

```bash
# Direct
RISKRIEG_HOME="$PWD" ./target/release/risk-bot

# Convenience scripts
./run.sh            # Linux / macOS
.\run.ps1           # Windows (run .\setup.ps1 once first)

# Via Cargo
cargo run --release -p risk-bot
```

`RISKRIEG_HOME` decides where `<root>/res/...` is read from. If unset, the bot checks `./res`, then `../res`. **Keep it consistent** — switching roots makes existing saves appear missing. Logging is controlled by `RUST_LOG` (default `info`).

### Docker (optional)

```bash
cp .env.example .env
# mount your assets under ./data/res
docker compose up -d
```

### systemd (optional)

See `systemd/heydan-rs.service`. **Never run the Java and Rust services simultaneously** with the same bot token and writable `res/saves/`.

### Updating

```bash
git pull
cargo build --release --locked -p risk-bot
```

Restart the running process or service after rebuilding. A running binary continues to use the Riskgine weights embedded at build time, so rebuild to activate updated weights (see [Riskgine](riskgine.md)).

## CLI reference

Run `risk-bot --help` for built-in usage. The first argument selects a mode:

| Invocation | Purpose |
|------------|---------|
| `risk-bot` | Start the Discord bot |
| `risk-bot --init` | Create `res/` directories and template config files |
| `risk-bot --check` | Verify credentials, maps (SHA-512), fonts, capital mask, and locales without connecting |
| `risk-bot --migrate <from> [options]` | Copy and validate saves, configs, maps, and assets from Java `heydan.risk` |
| `risk-bot --convert-map <in.rkm> [--out <out.rsm>]` | Convert a classic `.rkm` (+ sidecar metadata) into `.rsm` |
| `risk-bot --unpack-map <in> [--out <dir>]` | Unpack `.rkm`/`.rsm` into editable `map.json` + PNGs |
| `risk-bot --pack-map <dir> [--out <out.rsm>]` | Pack an edited folder back into a validated `.rsm` |
| `risk-bot --help` / `-h` | Show usage and environment variables |

The map tools accept `--out`/`-o` for the destination and default to sensible names (`<input>.rsm`, the input's file stem for unpacking, `<codename>.rsm` for packing). See [Map & Palette Formats](formats.md) for the file layouts these tools operate on.

### `--migrate` options

| Flag | Effect |
|------|--------|
| `--to <dir>` | Destination root (defaults to `RISKRIEG_HOME` / current root) |
| `--dry-run` | Validate and preview without writing anything |
| `--overwrite` | Replace existing files in the destination (default: skip) |
| `--write-env` | Generate `<dest>/.env` from source `res/auth/auth.json` without printing secrets |
| `--skip-auth` | Do not copy `auth.json` or generate `.env` |
| `--help` | Show help |

Example:

```bash
./target/release/risk-bot --migrate /path/to/heydan.risk --dry-run
./target/release/risk-bot --migrate /path/to/heydan.risk --write-env
./target/release/risk-bot --check
```

You can also reuse the Java `res/` folder in place with no copy:

```bash
RISKRIEG_HOME="/path/to/heydan.risk" ./target/release/risk-bot
```

See [Migration Guide](migration.md) for details.

## Environment variables

| Variable | Purpose |
|----------|---------|
| `DISCORD_TOKEN` | Bot token; overrides `res/auth/auth.json` |
| `DISCORD_OWNER_IDS` | Comma/space/semicolon-separated owner user IDs (auto-resolved from Discord if empty) |
| `DISCORD_CLIENT_ID` | Optional application/client ID used when generating `.env` during migration |
| `RISKRIEG_HOME` | Runtime data root (auto-detects `./res` or `../res` if unset) |
| `RISKRIEG_UPSTREAM_INVITE` | Default community invite shown in `/help` (`/config bot` overrides globally) |
| `RISKRIEG_UPTIME_KUMA_URL` | Full Uptime Kuma push URL; sends `status=up&msg=OK&ping=0` every 60 s (blank disables) |
| `RUST_LOG` | Log filter (default `info`) |

`.env` is loaded at startup but never overrides variables already present in the environment. See [Configuration](configuration.md) for the JSON config files managed at runtime by `/config` and `/services`.
