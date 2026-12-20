# Campaign Feature Spec (`rusky` / `hyd.rs`)

Single opt-in feature flag (`Feature::Campaign`, default `false` on `/create`) bringing supply lines, terrain defense, settlements, funds, manpower, buildings, bombing strikes, and rails to `hyd.rs` without touching classic Riskrieg.

All extra state lives in `LegacySave.extra["campaign"]` (omitted when empty) so legacy Java saves and classic games stay 100% compatible.

---

## Implemented Systems

### 1. Supply Lines & Terrain Defense
- **Toggle:** `/create ... features:campaign` (or `alliances,campaign`).
- **Supply BFS:** Spreads from each nation's capital and undamaged `Airport` tiles across owned connected territories using `.rsm`/`.rkm` edges plus player-built `rails`.
- **Unsupplied penalties:**
  - Attacking with no supplied adjacent attacker tile: `-2` attack die sides (floor `d6`).
  - Defending an unsupplied territory: `-1` defense die side (floor `d4`).
- **3-turn collapse:** Territories disconnected for `3` consecutive turns (unless connected to an undamaged `Airport`) revert to unclaimed; settlements degrade 1 tier and buildings become damaged.
- **Terrain defense (`.rsm` `biome`):**
  - `plains`: `+0`, `forest`: `+1`, `hills`: `+2`, `mountain`: `+3`, `urban`: `+1`, `desert`: `+0`.
  - Classic `.rkm` maps and unpainted `.rsm` maps default to `plains`.
- **Hard cap:** Combined non-capital defense (`d6` base + terrain + settlement + factory/fort + adjacent fort) is capped at **`d10`**.
- **Flanking:** Already active in `StandardAttack` (`1 + attacker_neighbors` `d8` vs `1 + defender_neighbors` `d6`).

### 2. Economy, Settlements & Buildings
- **Funds:** Earned at end of turn: `max(2, owned_tiles / 2) + settlements + undamaged factories`.
- **Manpower:** Derived from base `10` + settlements (`Town +10`, `City +12` [`+20%`], `Metropolis +13` [`+30%`]). Grants at most `+1` attack die side when attacker has `>= 1.5x` defender manpower (capped at `d9`).
- **Settlements (`Town` -> `City` -> `Metropolis`):**
  - Found `Town`: `6` funds. Upgrade to `City`: `10` funds. Upgrade to `Metropolis`: `16` funds.
  - Auto-upgrades every `4` consecutive turns held uncaptured.
  - Income: `Town +2`, `City +4`, `Metropolis +7`. Defense: `Town +0`, `City +1`, `Metropolis +2`.
  - Degrades 1 tier when captured or bombed.
- **Buildings (1 slot per tile, damaged instead of destroyed, repair = 50% funds cost):**
  - `Factory`: `12` funds, `10` mp | `+5` funds/turn, `+1` defense (repair `6` funds).
  - `Fort`: `10` funds, `15` mp | `+1` defense on tile and adjacent owned tiles (repair `5` funds).
  - `Airport`: `16` funds, `10` mp | supplies its tile and connected owned enclave (repair `8` funds).
  - `Anti-Air`: `12` funds, `10` mp | shields tile and adjacent owned tiles from bombing (`80% -> 35%` hit chance; repair `6` funds).

### 3. Air Strikes, Rails & Events
- **`/strike <target>`:** `14` funds, `10` manpower. On hit: damages building (50% repair), degrades settlement 1 tier, and applies `-1` claim allowance for 1 turn (floor `1`).
- **Rails (`/build <tile> Rail <to_territory>`):** `8` funds, `5` manpower. Connects two adjacent owned tiles as an artificial supply line.
- **Random events:** Rare (`10%` per turn) small positive events (`+4` funds trade boom or `+1` settlement growth) so RNG never ruins multi-week games.

### 4. Map Visuals (Unciv / WorldBox-style Borders + Biome Tints + Icons)
- **Terrain tint (Campaign-only):** subtle cartographic biome colors (`forest`, `hills`, `mountain`, `desert`, `urban`, `plains`) remain visible on both unclaimed and occupied territories.
- **Occupied territories (Campaign-only):** tinted nation fill over the underlying biome terrain (`34%` tint, `44%` for capitals) framed by a thick solid nation-colored outer frontier border (same-nation internal seams stay clean and thin). Classic non-Campaign games keep solid fills.
- **Unsupplied tiles:** subtle diagonal dark hatch overlay over the tinted terrain fill.
- **Rails:** dashed amber/gold line with dark casing between connected centroids.
- **Settlements & Buildings:** crisp high-contrast procedural bitmap silhouettes drawn inside territory boundaries (`Town`, `City`, `Metropolis`, `Factory`, `Fort`, `Airport`, `Anti-Air`). Damaged buildings render dimmed with a red diagonal slash.

---

## Commands
- `/campaign`: view funds, income, manpower, settlements, buildings, rails, and unsupplied countdowns.
- `/build <territory> <item> [to_territory]`: found/upgrade settlements, build/repair buildings, or lay rails.
- `/strike <target>`: launch a bomber run against an enemy territory.

---

## Biome Data & Rendering Note
All 17 bundled `.rsm` maps now include real geographic biome tags (`plains`, `forest`, `hills`, `mountain`, `desert`, `urban`) in `nodes[].biome`. Biome terrain tinting is strictly exclusive to games with `Feature::Campaign` enabled (classic non-Campaign games always render untouched base map colors). Edit any map's `map.json` via:

```bash
risk-bot --unpack-map res/maps/europe.rsm --out ./europe-edit
# edit nodes[].biome in ./europe-edit/map.json
risk-bot --pack-map ./europe-edit --out res/maps/europe.rsm
```
