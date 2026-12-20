# Campaign Feature Spec (`rusky` / `hyd.rs`)

Single opt-in feature flag (`Feature::Campaign`, default `false` on `/create`) bringing supply lines, terrain defense, settlements, funds, buildings, air power, and rails to `hyd.rs` without touching classic Riskrieg.

All extra state lives in optional fields on the save JSON (`#[serde(default)]`) so legacy Java saves and non-Campaign games remain 100% compatible.

---

## Phase 1: Supply Lines, Terrain Defense & Flanking (Implemented)

Requires **zero new commands** during play.

- **Toggle:** `/create ... campaign:true` enables `Feature::Campaign`.
- **Supply lines (BFS from capital):**
  - Spreads from each nation's capital across connected owned territories over `land`, `sea`, `strait`, and `rail` edges in `.rsm` maps.
  - A tile with no owned path to the nation's capital is marked **unsupplied** (even if coastal without a connected sea route).
  - Unsupplied combat modifiers:
    - Attacking from an unsupplied origin (or when no supplied adjacent attacker borders the target): `-2` attack die sides (floor `d6`).
    - Defending an unsupplied territory: `-1` defense die side (floor `d4`).
  - **3-turn collapse:** Each consecutive turn a tile stays disconnected increments its counter (`disconnected_turns`). At `3` turns (unless protected by an `Airport`), control is lost and the tile reverts to unclaimed. Reconnecting resets the counter to `0`.
  - Conquest capital relocation automatically recalculates supply from the new capital.
  - Brawl skips supply checks when a nation has no capital.
- **Terrain defense (from `.rsm` `biome`):**
  - `plains`: `+0` defense die sides
  - `forest`: `+1` defense die side
  - `hills`: `+2` defense die sides
  - `mountain`: `+3` defense die sides
  - `urban`: `+1` defense die side
  - `desert`: `+0` defense die sides
  - Classic `.rkm` maps (and unpainted `.rsm` maps) default all tiles to `plains`.
- **Hard defense cap:** `d6` base + terrain + settlement + fort/defense-post + capital bonus (when defending a capital) is capped at **`d10`** (`+4` max from non-capital modifiers, so even a fortified mountain city can be cracked with flanking).
- **Encirclement & flanking:** Already active in `StandardAttack` (`1 + attacker_neighbors` `d8` vs `1 + defender_neighbors` `d6`).
- **Map feedback:** Unsupplied territories receive a subtle diagonal hazard hatch overlay on rendered maps so pockets are obvious at a glance.

---

## Phase 2: Economy, Settlements & Buildings (Planned / Core Data Ready)

- **Funds:** Earned each turn from owned territories, settlements, and factories.
- **Manpower:** Derived from settlements (`Town` base, `City +20%`, `Metropolis +30%`), required alongside funds for war buildings. Any manpower combat bonus is strictly capped to prevent runaway snowballing.
- **Settlements (`Town` -> `City` -> `Metropolis`):**
  - Auto-upgrade over time or immediately with funds.
  - Grant extra income, manpower, and capped defense; **degrade one tier when captured**.
- **Buildings (1 slot per tile, damaged instead of destroyed, repaired for 50% cost):**
  - `Factory`: bonus funds per turn + small defense bonus.
  - `Defense Post / Fort`: defense bonus to tile and adjacent owned tiles (counts toward the `d10` cap).
  - `Airport`: prevents a disconnected enclave from collapsing after 3 turns.
  - `Anti-Aircraft (AA)`: reduces chance of enemy bombing hits on tile and neighbors.
- **Commands:** `/build <tile> <item|upgrade|repair>` and `/economy` (or summary inside `/stats`).

---

## Phase 3: Air, Rails & Random Events (Planned)

- **Bombers:** Damage target settlements/factories (forcing 50% repair) and temporarily reduce target claim allowance.
- **Rails:** Buildable edge upgrade using `.rsm`'s existing `EdgeKind::Rail` to create artificial supply links.
- **Random events:** Small, rare, capped optional events so RNG cannot ruin multi-week games.

---

## Biome Data Status

The **format problem** is completely solved by `.rsm`: every territory node in `map.json` stores `"biome"`, validated by `risk-map` and read directly by `rusky`.

The remaining work is **authoring data**: all 17 converted `.rsm` maps currently default to `"plains"`. Edit any map's `map.json` via:

```bash
risk-bot --unpack-map res/maps/europe.rsm --out ./europe-edit
# edit nodes[].biome in ./europe-edit/map.json
risk-bot --pack-map ./europe-edit --out res/maps/europe.rsm
```
