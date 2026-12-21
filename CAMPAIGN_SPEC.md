# Campaign (Beta, unfinished) Spec (`rusky` / `hyd.rs` Twilight)

Single opt-in feature flag (`Feature::Campaign`, default `false` on `/create`) bringing supply lines, terrain defense, civilian population, generous ammo, settlements, buildings, 3-branch tech tree, concentrated attacks, bombing strikes, nuclear weapons, and rails to `hyd.rs` without touching classic Riskrieg.

All extra state lives in `LegacySave.extra["campaign"]` (omitted when empty) so legacy Java saves and classic games stay 100% compatible.

---

## Implemented Systems

### 1. Supply Lines, Concentrated Attacks & Terrain Defense
- **Toggle:** `/create ... features:campaign` (or `alliances,campaign`).
- **Concentrated attacks:** Repeating an enemy tile in `/claim` (e.g. `/claim B2, B2, B2`) stacks sequential attack attempts on that tile, spending 1 claim per repeat and stopping early on capture.
- **Supply BFS:** Spreads from each nation's capital and undamaged `Airport` tiles across owned connected territories using `.rsm`/`.rkm` edges plus player-built `rails`.
- **Unsupplied penalties:**
  - Attacking with no supplied adjacent attacker tile: `-2` attack die sides (floor `d6`).
  - Defending an unsupplied territory: `-1` defense die side (floor `d4`).
- **Collapse timer:** Disconnected tiles revert to unclaimed after `3` consecutive turns (`4` with Defense Lv3) unless connected to an undamaged `Airport`; settlements degrade 1 tier and buildings become damaged.
- **Leave/kick cleanup:** `remove_player` wipes the departed nation's buildings, settlements, rails, economy, and `disconnected_turns`.
- **Terrain defense (`.rsm` `biome`):**
  - `plains`: `+0`, `forest`: `+1`, `hills`: `+2`, `mountain`: `+3`, `urban`: `+1`, `desert`: `+0`.
- **Hard cap:** Combined non-capital defense (`d6` base + terrain + settlement + factory/fort + adjacent fort) is capped at **`d10`**.
- **Flanking:** Active in `StandardAttack` (`1 + attacker_neighbors` `d8` vs `1 + defender_neighbors` `d6`).

### 2. Economy, Civilians, Ammo & Settlements
- **Funds:** Earned per turn from `max(2, owned_tiles / 2) + settlements + undamaged factories + civilian tax (pop / 20, cap +6) + Industry Lv1 (+2)`.
- **Civilians (Population):** Passive bonus from base `10 + owned / 3 + settlements` (`Town +8`, `City +16`, `Metropolis +26`). Boosts funds tax and raises manpower ceiling (`10 + settlements + (pop / 20) * 2`).
- **Ammo (non-bottlenecking):** Starts at `12`, gains `+6` base + `+4` per undamaged `Factory` + `+8` per undamaged `AmmoCamp` per turn (cap `60`). Free tile claims cost `0` ammo; enemy attacks spend `1` ammo; running out applies only `-1` attack die side (floor `d6`) and never soft-locks your turn.
- **Manpower advantage:** Grants `+1` attack die side when attacker has `>= 1.5x` defender manpower (cap `d9`, or `d10` with Military Lv3).
- **Settlements (`Town` -> `City` -> `Metropolis`):**
  - Found `Town`: `6` funds. Upgrade to `City`: `10` funds. Upgrade to `Metropolis`: `16` funds.
  - Auto-upgrades every `4` turns held uncaptured (`3` with Industry Lv3). Degrades 1 tier when captured or bombed.
  - Income/defense/pop: `Town` `+2` / `+0` / `+8`, `City` `+4` / `+1` / `+16`, `Metropolis` `+7` / `+2` / `+26`.

### 3. Buildings (1 slot per tile, transfer damaged on capture, 50% repair & demolish)
- `Factory`: `12` funds, `10` mp | `+5` income, `+4` ammo, `+1` defense (repair/demolish `6`).
- `Fort`: `10` funds, `15` mp | `+1` defense on tile and adjacent owned tiles (repair/demolish `5`).
- `Airport`: `16` funds, `10` mp | supplies its tile and connected owned enclave (repair/demolish `8`).
- `Anti-Air`: `12` funds, `10` mp | shields tile and neighbors from bombing (`80% -> 35%`, `20%` with Defense Lv2; repair/demolish `6`).
- `Command Post`: `8` funds, `8` mp | `+1` attack die side from tile or adjacent owned tiles (repair/demolish `4`).
- `Repair Depot`: `10` funds, `8` mp | auto-repairs 1 damaged building on self or neighbor each turn (repair/demolish `5`).
- `Ammo Camp`: `8` funds, `6` mp | `+8` ammo/turn (repair/demolish `4`).
- `Research Center`: `14` funds, `12` mp | unlocks tech & upgrades to `Lv2` (`14` funds) and `Lv3 Nuclear Silo` (`18` funds). `Lv3` Silo has `3` funds/turn upkeep and shields itself and adjacent owned tiles like AA. Capturing or directly nuking a `Lv2`/`Lv3` degrades it 1 level and damages it.
- `Spy Center`: `12` funds, `8` mp | unlocks `/spy` (`1` op/turn at `Lv1 Normal`, `2` at `Lv2 Stealth` [`12f`], `3` at `Lv3 Shadow` [`16f`]; repair/demolish `6`).

### 4. 3-Branch Tech Tree (`/research <branch>`)
Requires an undamaged `Research Center` of at least the target tier (`Lv1 = 10`, `Lv2 = 14`, `Lv3 = 18` funds):
- **Military:** `Lv1` (`-2` funds Command Post, Ammo Camp, `/strike`), `Lv2` (`-4` funds nukes), `Lv3` (attack cap `d9 -> d10`).
- **Industry:** `Lv1` (`+2` passive funds/turn), `Lv2` (`-2` funds Factory, Repair Depot, Rail), `Lv3` (settlement auto-upgrade `4 -> 3` turns).
- **Defense:** `Lv1` (`-2` funds Fort, Anti-Air), `Lv2` (AA/Silo cuts Bomber hit chance `35% -> 20%`), `Lv3` (unsupplied collapse `3 -> 4` turns).

### 5. Air Strikes, Nuclear Weapons, Rails & Events
- **`/strike <target>`:** `14` funds (`12` w/ Mil Lv1), `10` mp, `4` ammo.
- **`/nuke <target> <tier>`:**
  - `Nuclear Bomber` (needs undamaged `Research Center Lv2+` or `Airport`): `22` funds (`18` w/ Mil Lv2), `15` mp, `8` ammo. AA-interceptable (`80% -> 35%`, `20%` w/ Def Lv2). Hits target + up to 2 adjacent enemy tiles (`-1` claim penalty).
  - `Nuclear Missile` (needs undamaged `Lv3 Nuclear Silo`): `34` funds (`30` w/ Mil Lv2), `20` mp, `12` ammo. `100%` unshielded / `85%` vs AA. Hits target + all adjacent enemy tiles (`-2` claim penalty).
  - `Stealth Missile` (needs `Military Lv3` + undamaged `Lv3 Nuclear Silo`): `48` funds (`44` w/ Mil Lv2), `25` mp, `16` ammo. Bypasses all detectors/AA (`100%` hit chance). Any missile striking a `Research Center` also drops the defender's highest unlocked tech branch by 1 level.
- **`/spy <action> [player] [territory]` (covert, ephemeral results on success):**
  - `View`: free public dossier (territories, settlements, building count); sensitive fields are `[REDACTED]`.
  - `Intel` (`5f/3mp`): private report with exact funds, manpower, ammo, civilians, tech, building locations, and unsupplied tiles.
  - `SabotageTile` (`12f/8mp`): privately damages an enemy building (or raids `-3` ammo).
  - `SabotageResearch` (`14f/10mp`, needs `Spy Center Lv2+`): privately drops target's highest tech level by 1.
  - `CounterIntel` (`8f/6mp`): `3` turns of `-20%` enemy spy success and higher expose risk.
  - Caught spies trigger a public alert (Stealth/Shadow spies rarely expose the sender).
- **Rails (`/build Rail`):** `8` funds (`6` w/ Ind Lv2), `5` mp. Connects two adjacent owned tiles for supply.
- **Random events:** `10%` per turn small positive bonus (`+4` funds or `+1` settlement growth).

### 6. Map Visuals (Campaign-only)
- **Biome tints:** subtle cartographic colors across all 17 painted `.rsm` maps, strictly exclusive to `Campaign`.
- **Occupied territories:** Unciv/WorldBox-style tinted interiors framed by smooth 2D chamfer-BFS outer nation borders (clean internal seams).
- **Icons:** flat circular badges placed inside territory boundaries (including `Command Post`, `Repair Depot`, `Ammo Camp`, `Research Center`, and amber-ringed `Nuclear Silo`).

---

## Commands
- `/campaign`: view funds, manpower, civilians, ammo, tech, buildings, rails, silo upkeep, and unsupplied warnings.
- `/build <item> [territory] [to_territory]`: settlements, buildings, upgrades, `Repair`, `Repair All`, `Demolish` (50% refund), and rails.
- `/research <branch>`: advance `Military`, `Industry`, or `Defense` (`Lv1-Lv3`).
- `/strike <target>`: launch a conventional bombing run.
- `/nuke <target> <tier>`: launch a `Nuclear Bomber` or `Nuclear Missile`.
