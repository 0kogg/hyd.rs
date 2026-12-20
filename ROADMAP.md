# Roadmap (`hyd.rs` / `rusky`)

Tracks planned features and polish items after the core port, `.rsm`/`.rsp` formats, and `Campaign` feature.

## Planned Features

- **Custom scenarios (`.rss`):** Plain JSON scenario files defining map, mode, features, palette, and pre-set nations (borders, capitals, alliances, funds, settlements, buildings, rails). Load via `/create` preset or attachment.
- **Community maps & scenarios:** Shareable community catalog (per-server upload or moderated submission/approval queue) covering both `.rsm` maps and `.rss` scenarios.
- **Real biome tags on the 17 `.rsm` maps:** All 17 converted `.rsm` maps currently default to `"plains"`. Paint real terrain (`forest`, `hills`, `mountain`, `desert`, `urban`) into `nodes[].biome` using `--unpack-map` / `--pack-map` (code already reads them).
- **Optional biome terrain color tint:** Subtle per-biome land tinting on rendered maps with contrast-safe territory label text.
- **Minor polish:** Add `/campaign`, `/build`, `/strike` references to `/help` (or a dedicated Campaign mode/help view), and tune Campaign badge placement/size based on mobile testing.

## Completed Milestones

- Core Rust port of `heydan.risk` (23 Java-parity commands + 3 `Campaign` commands).
- Standalone repo with bundled `res/` assets (17 `.rsm` maps, 12 fonts, images, palettes, 3 locales).
- Java-to-Rust migration CLI (`risk-bot --migrate`).
- `.rsm` (Rusky Map) and `.rsp` (Rusky Palette) v1 codecs, auto-detection, and `--convert-map` / `--unpack-map` / `--pack-map`.
- `Campaign` feature (supply BFS, 3-turn collapse, biome defense cap, funds, manpower, settlements, factories, forts, airports, anti-air, bombing strikes, rails, procedural badged map icons).
- Option A crisp `Arial` color list font, `1600px` `Lanczos3` map rendering, exact Java `/help`, `/stats`, and `TurnEmbedUtil` wording.
- `Nickname (@username)` player formatting across embeds, stored per game on `/join` with cache fallback.
