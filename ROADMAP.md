# Roadmap (`hyd.rs` / `rusky`)

Tracks planned features and polish items after the core port, `.rsm`/`.rsp` formats, and `Campaign` feature.

## Planned Features

- **Custom scenarios (`.rss`):** Plain JSON scenario files defining map, mode, features, palette, and pre-set nations (borders, capitals, alliances, funds, settlements, buildings, rails). Load via `/create` preset or attachment.
- **Community maps & scenarios:** Shareable community catalog (per-server upload or moderated submission/approval queue) covering both `.rsm` maps and `.rss` scenarios.
- **Mobile badge tuning:** Further tweak Campaign badge placement/size if needed based on live mobile testing.

## Completed Milestones

- Core Rust port of `heydan.risk` (23 Java-parity commands + 3 `Campaign` commands).
- Standalone repo with bundled `res/` assets (17 `.rsm` maps, 12 fonts, images, palettes, 4 locales).
- Java-to-Rust migration CLI (`risk-bot --migrate`).
- `.rsm` (Rusky Map) and `.rsp` (Rusky Palette) v1 codecs, auto-detection, and `--convert-map` / `--unpack-map` / `--pack-map`.
- `Campaign (Beta, unfinished)` / **Twilight** update (supply BFS, 3/4-turn collapse, leave/kick cleanup, concentrated attacks with breakdown summary, biome defense cap, funds, manpower, civilians, non-bottlenecking ammo + `Ammo Camp`, settlements, factories, forts, airports, anti-air, `Command Post`, `Repair Depot`, `Research Center -> Lv3 Nuclear Silo`, `Spy Center` Lv1-Lv3, demolish/repair-all, 3-branch tech tree, `/spy` covert intel & sabotage, `/strike`, `/nuke` Bomber/Missile/Stealth Missile, research loss on lab hits, label-safe rails, classic & Campaign outer nation borders, `/campaign` Status/Guide/Tech views, procedural badged map icons).
- Real geographic biome tags across all 17 bundled `.rsm` maps (`plains`, `forest`, `hills`, `mountain`, `desert`, `urban`), Campaign-only biome color tints, Unciv/WorldBox-style tinted occupied territories with thick outer nation borders, and Campaign info in `/help`.
- Option A crisp `Arial` color list font, `1600px` `Lanczos3` map rendering, exact Java `/help`, `/stats`, and `TurnEmbedUtil` wording.
- `Nickname (@username)` player formatting across embeds, stored per game on `/join` with cache fallback.
- Java-style ephemeral ACK embed followed by public interaction followup reply (runner sees map replying to ACK; others see `Original message was deleted`) across all 15 public commands.
