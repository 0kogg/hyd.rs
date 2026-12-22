# Commands Reference

The Rust bot registers **39 top-level slash commands** across nine modules (the original Java baseline had 23; the Rust version expands it with Campaign, Riskgine, replays, and AI features). Commands are defined in `crates/risk-bot/src/commands/` and registered in `crates/risk-bot/src/main.rs`.

> Note: `/map` is registered from the Rust function `map_select` via `rename = "map"`. Subcommands are shown as `/parent child`.

Most commands are **guild-only** and defer with an ephemeral acknowledgement embed, followed by a public reply carrying the map or results. Owner-only commands require a Discord user ID in `DISCORD_OWNER_IDS` / `auth.json` (auto-resolved from the application owner if empty).

## General

| Command | Parameters | Description |
|---------|------------|-------------|
| `/ping` (alias `/pong`) | — | Status: gateway/REST latency, uptime, render p95 (ephemeral) |
| `/help` | `mode` (optional: Conquest/Regicide/Brawl/Blitzkrieg) | Getting-started guide, mode rules, Campaign info, invite/source/bug buttons |
| `/maps` | `flavor` (optional: Official/Community) | List playable maps (availability `AVAILABLE`) |

## Setup

| Command | Parameters | Description |
|---------|------------|-------------|
| `/create` | `mode` (Conquest/Regicide/Brawl/Blitzkrieg/Random), `palette` (optional), `file` (custom palette JSON), `features` (comma-separated, autocompleted) | Create a new round in the current channel; posts palette preview |
| `/join` | `color` (from palette), `player_name` (optional) | Join the round; color defaults handled by palette parsing |
| `/map` | `title` (codename or display name, autocompleted) | Select the map; requires being a player |
| `/start` (aliases `/begin`, `/play`) | `order` (Colors/Random), `reverse`, `randomize_first` | Start the game; only a player may start |

## Game

| Command | Parameters | Description |
|---------|------------|-------------|
| `/claim` (aliases `/attack`, `/take`) | `territories` (e.g. `1A, 2A..4A`), `override` (optional) | Take your turn; repeating an enemy tile stacks attacks (Campaign) |
| `/skip` | — | Pass your turn; moderators with Timeout Members can skip the current player |
| `/turn` | — | Show the current map and whose turn it is |
| `/palette` | `palette` (optional preset), `file` (optional custom JSON) | View or change the current game's palette |
| `/stats` | `color` (optional, from palette) | Standings/statistics for the game or a specific nation |
| `/leave` (alias `/forfeit`) | — | Leave the current game (wipes Campaign state for that nation) |

## Alliances

| Command | Parameters | Description |
|---------|------------|-------------|
| `/ally` (alias `/accept`) | `player` | Form or request an alliance |
| `/unally` (alias `/deny`) | `player` | Break or deny an alliance |
| `/alliances` | subcommands: `list [player]`, `graph` | List allies/pending requests or render an alliance graph PNG |
| `/give` (alias `/cede`) | `player` (mutual ally), `territories` | Transfer non-capital territories to an ally |

## Admin / Moderation

| Command | Parameters | Requirements | Description |
|---------|------------|--------------|-------------|
| `/kick` | `color` | Kick Members | Forcibly remove a player from the current game |
| `/end` | — | — | End an active game in the current channel |
| `/analysis` | `enabled` (optional toggle) | — | Toggle realtime Riskgine analysis on the current game |
| `/services` | `service`, `action`, `channel` (optional), `interval` (optional) | Manage Guild | Enable/disable/adjust automatic turn reminders (e.g. `30m`, `4h`, `7d`) |
| `/config` | subcommands: `server`, `bot`, `view` | — | View/change server and owner-only bot settings |
| `/config server` | `item`, `enabled` | Manage Server | Toggle a per-server setting |
| `/config bot` | `item`, `enabled` (optional), `invite` (optional) | Owner | Owner-only bot settings, including community invite |
| `/config view` | — | — | View current configuration |
| `/addmap` | `file` (.rkm/.rsm), `vertical_align`, `horizontal_align`, `overwrite` | Administrator | Add a map; validates saves for conflicts before overwriting |
| `/adjustmap` | subcommands: `alignment`, `availability`, `flavor` | Owner | Adjust map metadata |
| `/namestyle` | subcommands: `set`, `reset` | Owner | Set/reset the bot's Discord display-name style across servers |
| `/train` | `apply` (optional bool) | Owner | Preview/apply Riskgine training on consented data |
| `/calibrate` | — | Owner | Benchmark this host and refresh the cached RAC profile |

## Expert recording (owner-only)

| Command | Parameters | Description |
|---------|------------|-------------|
| `/expertrec` | subcommands: `start`, `add`, `remove`, `status`, `stop`, `list`, `inspect`, `notes`, `export`, `cancel`, `delete` | Manage private research recordings for the channel's game |
| `/expertrec start` | — | Start a session with a stable UUID (one per channel) |
| `/expertrec add` / `remove` | `expert` (user) | Designate/remove an expert from future decisions |
| `/expertrec status` | — | Show session, designations, consent, note counts (private) |
| `/expertrec list` | — | List the 20 most recent sessions |
| `/expertrec inspect` | `session` (UUID) | Show session metadata and decision IDs |
| `/expertrec notes` | `session` (optional) | Privately view recent annotations |
| `/expertrec stop` | — | Retain data, continue the game |
| `/expertrec export` | `session` (UUID) | Private JSON attachment after the game (≤8 MiB) |
| `/expertrec cancel` / `delete` | `session` (UUID for delete) | Permanently discard a recording |
| `/expertconsent` | `allow` (bool), `session` (optional) | Opt in to, or withdraw from, retaining/training on your contributions |
| `/annotate` | `reasoning`, `turn` (optional ID), `preferred`/`rejected` (territories), `confidence`, `corrects`, `public` | Annotate a recorded decision with reasoning/plans |

## Campaign (require `features:campaign`)

| Command | Parameters | Description |
|---------|------------|-------------|
| `/campaign` | `view` (optional: Status/Guide/Tech) | Show funds, manpower, civilians, ammo, tech, buildings, rails, silo upkeep, unsupplied warnings |
| `/build` | `item`, `territory` (optional), `to_territory` (only for Rail) | Build/upgrade/repair/demolish settlements, buildings, or lay a rail |
| `/research` | `branch` (Military/Industry/Defense) | Advance a tech branch to the next level (Lv1–Lv3) |
| `/strike` | `target` (enemy territory ID) | Conventional bombing run |
| `/nuke` | `target`, `tier` (Bomber/Missile) | Launch a nuclear bomber or missile (Stealth Missile requires Military Lv3) |
| `/spy` | `action`, `player` (optional), `territory` (optional) | Public dossier, covert intel, or sabotage via Spy Center |

## Replays & analysis

| Command | Parameters | Description |
|---------|------------|-------------|
| `/replays` | — | List finished matches from the last 7 days in this server |
| `/replay` | `match` (optional ID), `view` (Summary/Turn), `turn` (number) | Open the interactive replay/analysis viewer |

Victory embeds also attach **Analysis** and **Replay** buttons; the interactive scrubber supports `Start / Prev / Next / End / Summary` and shows the eval bar, move tag, and suggested best move.

## Bot AI

| Command | Parameters | Description |
|---------|------------|-------------|
| `/addbot` | `color` (optional), `difficulty` (optional) | Add a Riskgine AI opponent during setup; the bot auto-plays up to 6 consecutive turns when triggered |

## Command conventions

- **Ephemeral acknowledgement**: most public commands first reply with a short ephemeral embed, then post a public followup carrying the map/result. This matches Java behavior.
- **Per-game locking**: all game mutations go through `GameService.game_lock(guild, channel)`, so simultaneous commands in one channel are serialized.
- **Named formatting**: players are shown as `Nickname (@username)`, stored per game on `/join` with a cache fallback.
- **Error handling**: failures return an ephemeral "Couldn't run /command" embed with a sanitized message and are logged with the command name.
- **Aliases**: `/pong`, `/attack`, `/take`, `/begin`, `/play`, `/forfeit`, `/accept`, `/deny`, `/cede` work as shortcuts for their canonical commands.
