# Configuration

Configuration is split between environment variables (secrets and runtime toggles) and JSON files under `RISKRIEG_HOME/res/`. Most files can be managed at runtime with the `/config` and `/services` slash commands; only owner-only settings require bot-owner privileges.

## Data root resolution

`DataPaths` determines the root as follows:

1. `RISKRIEG_HOME` if set.
2. Otherwise `./res` if it exists.
3. Otherwise `../res`.

All paths below are relative to that root. **Keep `RISKRIEG_HOME` stable** — changing it makes existing saves and configurations appear missing.

## Path reference

| Path | Purpose |
|------|---------|
| `.env` or `res/auth/auth.json` | Bot token and owner IDs |
| `res/config/bot/config.json` | Global bot settings |
| `res/config/server/config-<guildId>.json` | Per-server settings |
| `res/config/service/automatic-ping/<guildId>/<channelId>.json` | Turn-reminder schedules |
| `res/config/bot/name-style.json` | Bot display-name style (managed by `/config namestyle`) |
| `res/config/riskgine/weights.json` | Checked-in weights-only Riskgine artifact |
| `res/config/riskgine/training.json` | Optional local training source weights |
| `res/config/riskgine/last-auto-train.txt` | Local marker for Monday auto-train |
| `res/config/riskgine/calibration.json` | Local-only hardware calibration cache (never committed) |
| `res/saves/<guildId>/<channelId>.json` | Game saves (Java-compatible) |
| `res/backups/` | Daily save backups |
| `res/maps/`, `res/maps/metadata/` | Map files and sidecar metadata |
| `res/colors/players.json` | Player color definitions |
| `res/replays/<guildId>/` | Finished 7-day match replays |
| `res/training/expert/`, `res/training/selfplay/` | Consented research data |
| `res/lang/command/<cmd>/` | Localization bundles |
| `res/font/`, `res/images/`, `res/config/palettes/` | Bundled rendering assets |

## Environment variables

See [Installation & CLI](installation.md#environment-variables) for the full table. Key points:

- `DISCORD_TOKEN` takes precedence over `auth.json`. `DISCORD_OWNER_IDS` accepts comma-, space-, or semicolon-separated IDs; the bot auto-resolves the application owner from Discord if no owners are configured.
- `RISKRIEG_UPSTREAM_INVITE` supplies the default community invite in `/help`; `/config bot` overrides it globally.
- `RISKRIEG_UPTIME_KUMA_URL` enables a 60-second heartbeat. Leave it blank to disable.
- `RUST_LOG` sets the tracing filter (`info` by default).

## Authentication (`AuthConfig`)

`res/auth/auth.json` is the Java-compatible form:

```json
{
  "token": "YOUR_DISCORD_BOT_TOKEN",
  "clientId": "123456789012345678",
  "ownerIds": ["123456789012345678"]
}
```

The Rust loader accepts many aliases for compatibility: `token`/`botToken`/`bot_token`, `clientId`/`client_id`/`clientID`/`applicationId`/`application_id`, and `ownerIds`/`ownerId`/`ownerID`/`owner_ids`/`owner`/`owners` (a single string or a list). Tokens are trimmed and must be non-blank; duplicate owner IDs are removed.

Precedence: a non-empty `DISCORD_TOKEN` in the environment wins entirely (with `DISCORD_OWNER_IDS` and optional `DISCORD_CLIENT_ID`); otherwise the JSON file is read.

## Global bot config (`BotConfig`)

`res/config/bot/config.json`:

```json
{
  "registerCommandsOnStartup": true,
  "upstreamInvite": ""
}
```

- `registerCommandsOnStartup` (default `true`): register all slash commands globally on startup.
- `upstreamInvite`: global community invite shown in `/help` (owner-managed via `/config bot`).

## Per-server config (`ServerConfig`)

`res/config/server/config-<guildId>.json`:

```json
{
  "guildId": 123456789012345678,
  "kickOnServerExit": false,
  "mentionOnTurn": true,
  "allowTrainingData": true,
  "upstreamInvite": ""
}
```

| Field | Default | Meaning |
|-------|---------|---------|
| `kickOnServerExit` | `false` | Remove players when they leave the server (config-only in Java too) |
| `mentionOnTurn` | `true` | Ping the current player in turn embeds |
| `allowTrainingData` | `true` | Allow finished games from this server to train Riskgine (an **opt-out**; legacy configs default to allowed) |
| `upstreamInvite` | `""` | Server-specific community invite |

Missing or corrupt server configs default to `allowTrainingData: true`. `/config server` toggles these at runtime.

## Automatic pings (`AutomaticPingConfig`)

`res/config/service/automatic-ping/<guildId>/<channelId>.json`:

```json
{
  "groupId": "123456789012345678",
  "identifier": { "value": "987654321098765432" },
  "enabled": true,
  "interval": { "period": 4, "unit": "HOURS" },
  "lastPing": null
}
```

- `Interval` units are `MINUTES`, `HOURS`, or `DAYS`. Intervals are clamped to 30 minutes–7 days.
- `/services` accepts human strings such as `30m`, `4h`, `7d`; bare numbers are minutes.
- Reminders fire only when the game has been idle for at least one full interval. If Discord reports `UNKNOWN_CHANNEL` (code `10003`), the service disables itself automatically.
- Managed with `/services automatic-ping on|off|interval`.

## Display name style (`NameStyleConfig`)

`res/config/bot/name-style.json` (managed by `/config namestyle set|reset`):

```json
{
  "font": 5,
  "effect": 2,
  "colors": [16711680, 255]
}
```

Validation: `font` must be 1–12, `effect` 1–6, `colors` 1–2 RGB values in `0..=0xFFFFFF`, and effect `2` (gradient) requires two colors. The style is applied across cached guilds via Discord's `PATCH /guilds/{id}/members/@me` (skipping guilds where the bot lacks `CHANGE_NICKNAME`), with 250 ms spacing. A reset removes the file once the rollout completes.

## Riskgine configs

- `weights.json`: weights-only artifact. Preview is default; `apply:true` only writes when held-out validation improves, preserving the previous artifact as `previous-weights.json`. Only this file is intended for source control.
- `training.json`: optional source weights (defaults shown below; see [Riskgine](riskgine.md#training-source-weights)).
- `calibration.json`: local numeric hardware profile (RAC). Never committed or uploaded.
- `last-auto-train.txt`: tracks the last Monday the background trainer ran.

```json
{
  "human": 1.0,
  "mixed_bot": 1.0,
  "self_play": 1.0,
  "expert": 5.0,
  "expert_annotated": 10.0,
  "per_expert": {},
  "expert_mass_floor": 0.1,
  "expert_mass_cap": 0.8,
  "self_play_mass_cap": 0.5
}
```

## Backup & retention policy

- **Saves**: daily ZIP backups (1-hour initial delay, 24-hour period), retaining the last 7.
- **Replays**: pruned after 7 days by the background sweep.
- **Expert recordings**: retained until an owner deletes them (ordinary replay cleanup does not touch them).

All writes use temp-file + atomic rename so a crash cannot leave a partially-written config or save.
