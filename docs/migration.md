# Migration Guide: Java `heydan.risk` → `hyd.rs`

`hyd.rs` reads the exact same `res/` layout, save format, `.rkm` maps, and config JSON files as the Java `heydan.risk` bot. Migration is therefore a **copy-and-validate** operation, not a format conversion: existing saves, configs, and maps work unchanged.

> **Stop the Java `heydan.risk` process before starting `hyd.rs` with the same bot token.** Never run both services simultaneously against the same token and writable `res/saves/`.

## What is migrated

`migrate_from_java` copies and validates these categories:

- **Saves** (`res/saves/`): validated against the Java Jackson save schema.
- **Maps** (`res/maps/*.rkm` + `metadata/*.json`): verified with SHA-512 checksums.
- **Auth** (`res/auth/auth.json`): copied, or converted into `.env`.
- **Configs** (`res/config/`): bot, server, automatic-ping, palette, and other JSON configs.
- **Assets**: fonts, images, colors, locales, and other bundled resources.

The migration report prints a per-category breakdown, counts of copied/skipped files, validated saves/maps, and any warnings. Secret values are never printed.

## Option A: reuse the Java `res/` in place (no copy)

If you want a single shared data directory:

```bash
RISKRIEG_HOME="/path/to/heydan.risk" ./target/release/risk-bot
```

The bot reads Java saves and configs in place. When source and destination resolve to the same `res/`, migration reports this and performs no copy.

## Option B: copy into this checkout

### 1. Preview and validate (no writes)

```bash
./target/release/risk-bot --migrate /path/to/heydan.risk --dry-run
```

Dry-run validates saves, maps (SHA-512), and configs and previews what would be copied — without writing anything. Review warnings before proceeding.

### 2. Copy (optionally converting auth to `.env`)

```bash
# Copy data, converting auth.json into .env
./target/release/risk-bot --migrate /path/to/heydan.risk --write-env

# Or copy auth.json as-is (default)
./target/release/risk-bot --migrate /path/to/heydan.risk
```

Files that already exist in the destination are **skipped by default**; pass `--overwrite` to replace them. Use `--skip-auth` to avoid touching credentials entirely. `--to <dir>` overrides the destination root (default: `RISKRIEG_HOME` or the current root).

`--write-env` writes `DISCORD_TOKEN`, `DISCORD_OWNER_IDS`, and `DISCORD_CLIENT_ID` into `<dest>/.env` without printing secret values.

### 3. Verify

```bash
./target/release/risk-bot --check
```

This confirms credentials, maps, capital mask, fonts, and locales are all present and valid before you connect to Discord.

### 4. Start

```bash
RISKRIEG_HOME="$PWD" ./target/release/risk-bot
```

## Compatibility details

### Save format
`LegacySave` mirrors the Java Jackson schema (`identifier`, `constants`, `palette`/`sortedColorSet`, `creationTime`/`updatedTime` as `{seconds, nanos}`, `phase`, `mapCodename`, `players`, `nations`, `claims`, `alliances`, `featureFlags`, polymorphic `type`). No rewrite is needed.

### Config aliases
The Rust config loaders accept Java field-name variants so old configs load unchanged:

- Auth: `token`/`botToken`/`bot_token`, `clientId`/`client_id`/`applicationId`, `ownerIds`/`ownerID`/`owners` (string or list).
- `allowTrainingData` defaults to `true` for legacy server configs that predate the setting (it is an **opt-out**).
- `Interval` uses Java `TimeUnit` names `MINUTES`/`HOURS`/`DAYS`.

### Maps
Classic `.rkm` files (signature `83 52 4B 4D 0D 0A 1A 0A`, chunk order `MCNM, MDNM, MATN, VTCS, EDGS, MIBS, MITX, CKSM`) are decoded and SHA-512 verified. `.rsm` is preferred when both formats exist for a codename. You can convert maps to the editable `.rsm` format at any time with `--convert-map` (see [Map & Palette Formats](formats.md)).

### Feature flags
Campaign and Analysis state is additive. Classic saves contain no campaign data; the Rust code omits `extra["campaign"]` when empty, so round-tripping a classic save preserves compatibility with the Java bot.

## Rollback

Migration copies rather than modifies source data (unless you pass `--overwrite` into a shared destination). To roll back:

1. Stop `hyd.rs`.
2. Restore any overwritten files in the destination from a backup (daily backups live in `res/backups/`).
3. Start the Java bot again.

Keep `RISKRIEG_HOME` consistent between restarts so saves are always read from the same root.
