# hyd.rs Documentation

Welcome to the **hyd.rs** documentation. This is a Rust rewrite of the Java `heydan.risk` project (Riskrieg Discord bot) — a turn-based territory strategy game for Discord.

## Quick Navigation

| Section | Description |
|---------|-------------|
| [Architecture](architecture.md) | Crate breakdown, data flow, and design principles |
| [Installation & CLI](installation.md) | Building, running, and CLI flags |
| [Configuration](configuration.md) | Environment variables, auth, server configs |
| [Game Modes](game-modes.md) | Conquest, Regicide, Brawl, Blitzkrieg, Campaign |
| [Campaign Mode](campaign.md) | Supply, economy, buildings, tech, nukes, espionage |
| [Riskgine AI](riskgine.md) | MCTS, evaluators, self-play, replay analysis |
| [Map & Palette Formats](formats.md) | `.rsm` (Rusky Map), `.rsp` (Rusky Palette), `.rkm` (legacy) |
| [Commands Reference](commands.md) | All 39 slash commands across 9 categories |
| [Migration Guide](migration.md) | Java → Rust data migration |
| [Development](development.md) | Building, testing, contributing |

---

## Project Overview

**hyd.rs** (pronounced "high-d-r-s") is a Discord bot for playing Risk-like territory strategy games. It supports multiple game modes, an extensive **Campaign** expansion (beta), and an AI engine called **Riskgine** for post-game analysis and bot players.

### Key Features

- **4 Game Modes**: Conquest, Regicide, Brawl, Blitzkrieg (plus a Random selector) — with opt-in Campaign and Analysis feature flags
- **39 Slash Commands** across 9 categories (General, Setup, Game, Alliances, Admin, Campaign, Expert, Replays, Bot AI); expanded from the 23-command Java baseline
- **4 Background Services**: Auto-ping reminders, name style rollout, daily backups, weekly AI training
- **Campaign Mode (Beta)**: Supply lines, economy (funds/manpower/ammo), 12 building types, 3-branch tech tree, nuclear weapons, espionage, rail networks
- **Riskgine AI**: MCTS search, exact dice LUT, linear & NNUE evaluators, calibration, headless self-play
- **Map Formats**: `.rsm` (ZIP-based Rusky Map), `.rsp` (Rusky Palette), backward-compatible `.rkm` (legacy binary)
- **Data Migration**: One-way migration from Java `heydan.risk` via `--migrate` flag

### Tech Stack

| Layer | Technology |
|-------|------------|
| Discord | Serenity + Poise (slash commands) |
| Async Runtime | Tokio |
| Rendering | cosmic-text (typography), image (PNG), Lanczos3 scaling |
| Serialization | Serde (JSON), bincode (replays), zip (RSM) |
| AI/ML | Custom MCTS, NNUE (no external ML framework) |
| Storage | File-based (JSON saves, atomic writes) |

### License

GPL-3.0-or-later — see [LICENSE](../LICENSE).

---

## Getting Started

```bash
# Clone and build
git clone https://github.com/0kogg/hyd.rs
cd hyd.rs
cargo build --release

# Configure (copy examples and edit)
cp .env.example .env
cp auth.example.json auth.json
# Edit .env and auth.json with your Discord bot token and owner IDs

# Run
cargo run --release -p risk-bot
```

See [Installation & CLI](installation.md) for detailed instructions.