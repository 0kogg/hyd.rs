# Campaign Mode (Beta, unfinished)

Campaign (codenamed **Twilight**) is a single opt-in feature flag (`Feature::Campaign`, off by default) that adds supply lines, economy, settlements, buildings, a three-branch tech tree, bombing, nuclear weapons, espionage, and rails on top of the classic game. It does **not** alter classic Riskrieg: all extra state lives in `LegacySave.extra["campaign"]` and is omitted when empty, so legacy Java saves and classic games remain 100% compatible.

> Enable it with `/create ... features:campaign` (or `alliances,campaign`).

## 1. Supply lines, concentrated attacks & terrain defense

- **Concentrated attacks**: repeat an enemy tile in `/claim` (e.g. `/claim B2, B2, B2`) to stack sequential attack attempts on it, spending 1 claim per repeat and stopping early on capture.
- **Supply BFS**: supply spreads from each nation's capital and undamaged `Airport` tiles across owned connected territories using map edges plus player-built `rails`.
- **Unsupplied penalties**:
  - Attacking with no supplied adjacent attacker tile: **−2 attack die sides** (floor d6).
  - Defending an unsupplied territory: **−1 defense die side** (floor d4).
- **Collapse timer**: disconnected tiles revert to unclaimed after **3 consecutive turns** (**4** with Defense Lv3), unless connected to an undamaged Airport; settlements degrade one tier and buildings become damaged.
- **Cleanup**: `/leave` or `/kick` wipes the departed nation's buildings, settlements, rails, economy, and `disconnected_turns`.
- **Terrain defense** (from `.rsm` `biome`): `plains` +0, `forest` +1, `hills` +2, `mountain` +3, `urban` +1, `desert` +0.
- **Hard cap**: combined non-capital defense (d6 base + terrain + settlement + factory/fort + adjacent fort) is capped at **d10**.
- **Flanking**: active in `StandardAttack` — `1 + attacker_neighbors` d8 versus `1 + defender_neighbors` d6.

## 2. Economy, civilians, ammo & settlements

- **Funds** per turn: `max(2, owned_tiles / 2) + settlements + undamaged factories + civilian tax (pop / 20, cap +6) + Industry Lv1 (+2)`.
- **Civilians (population)**: base `10 + owned / 3 + settlements` (Town +8, City +16, Metropolis +26). Boosts funds tax and raises the manpower ceiling to `10 + settlements + (pop / 20) * 2`.
- **Ammo** (deliberately non-bottlenecking): starts at **12**, gains `+6` per turn plus `+4` per undamaged Factory and `+8` per undamaged Ammo Camp (cap **60**). Free tile claims cost 0 ammo; enemy attacks cost 1. Running out applies only −1 attack die side (floor d6) and never soft-locks your turn.
- **Manpower advantage**: +1 attack die side when the attacker has at least 1.5× the defender's manpower (cap d9, or d10 with Military Lv3).
- **Settlements** (`Town → City → Metropolis`):

| Tier | Found/Upgrade | Income | Defense | Population |
|------|---------------|--------|---------|------------|
| Town | 6 funds | +2 | +0 | +8 |
| City | 10 funds | +4 | +1 | +16 |
| Metropolis | 16 funds | +7 | +2 | +26 |

Settlements auto-upgrade every 4 turns held uncaptured (3 with Industry Lv3) and degrade one tier when captured or bombed.

## 3. Buildings

One building slot per tile. Buildings transfer **damaged** on capture; repair and demolish refund 50% of the base cost.

| Building | Cost (funds / mp) | Effect | Repair/Demolish |
|----------|-------------------|--------|-----------------|
| **Factory** | 12 / 10 | +5 income, +4 ammo, +1 defense | 6 |
| **Fort** | 10 / 15 | +1 defense on tile and adjacent owned tiles | 5 |
| **Airport** | 16 / 10 | Supplies its tile and connected owned enclave | 8 |
| **Anti-Air** | 12 / 10 | Shields tile and neighbors from bombing (80% → 35%, 20% w/ Def Lv2) | 6 |
| **Command Post** | 8 / 8 | +1 attack die side from tile or adjacent owned tiles | 4 |
| **Repair Depot** | 10 / 8 | Auto-repairs 1 damaged building on self or neighbor each turn | 5 |
| **Ammo Camp** | 8 / 6 | +8 ammo/turn | 4 |
| **Research Center** | 14 / 12 | Unlocks tech; upgrades to Lv2 (14f) and Lv3 **Nuclear Silo** (18f). Lv3 Silo has 3f/turn upkeep and shields itself + adjacent tiles like AA. Capturing/nuking Lv2/Lv3 degrades it and damages it. | 6 |
| **Spy Center** | 12 / 8 | Unlocks `/spy`: Lv1 Normal (1 op/turn), Lv2 Stealth (2 ops, 12f), Lv3 Shadow (3 ops, 16f) | 6 |

## 4. Three-branch tech tree (`/research <branch>`)

Research requires an undamaged Research Center of at least the target tier (Lv1 = 10 funds, Lv2 = 14, Lv3 = 18):

| Branch | Lv1 | Lv2 | Lv3 |
|--------|-----|-----|-----|
| **Military** | −2 funds: Command Post, Ammo Camp, `/strike` | −4 funds: nukes | Attack cap d9 → d10 |
| **Industry** | +2 passive funds/turn | −2 funds: Factory, Repair Depot, Rail | Settlement auto-upgrade 4 → 3 turns |
| **Defense** | −2 funds: Fort, Anti-Air | AA/Silo cut Bomber hit chance 35% → 20% | Unsupplied collapse 3 → 4 turns |

## 5. Air strikes, nuclear weapons, rails & events

### `/strike <target>` (conventional bombing)
14 funds (12 with Military Lv1), 10 mp, 4 ammo.

### `/nuke <target> <tier>`

| Tier | Requirements | Cost (f / mp / ammo) | Detection | Effect |
|------|--------------|----------------------|-----------|--------|
| **Nuclear Bomber** | Undamaged Research Center Lv2+ or Airport | 22 (18 w/ Mil Lv2) / 15 / 8 | AA-interceptable (80% → 35%, 20% w/ Def Lv2) | Hits target + up to 2 adjacent enemy tiles (−1 claim penalty) |
| **Nuclear Missile** | Undamaged Lv3 Nuclear Silo | 34 (30 w/ Mil Lv2) / 20 / 12 | 100% unshielded, 85% vs AA | Hits target + all adjacent enemy tiles (−2 claim penalty) |
| **Stealth Missile** | Military Lv3 + undamaged Lv3 Nuclear Silo | 48 (44 w/ Mil Lv2) / 25 / 16 | Bypasses all detectors/AA (100% hit) | As Missile; any missile striking a Research Center drops the defender's highest unlocked tech branch by 1 |

### `/spy <action> [player] [territory]` (covert; results private on success)

| Action | Cost | Effect |
|--------|------|--------|
| `View` | free | Public dossier (territories, settlements, building count); sensitive fields `[REDACTED]` |
| `Intel` | 5f / 3mp | Private exact funds, manpower, ammo, civilians, tech, building locations, unsupplied tiles |
| `SabotageTile` | 12f / 8mp | Privately damage an enemy building (or raid −3 ammo) |
| `SabotageResearch` | 14f / 10mp (Spy Center Lv2+) | Privately drop target's highest tech level by 1 |
| `CounterIntel` | 8f / 6mp | 3 turns of −20% enemy spy success and higher expose risk |

Caught spies trigger a public alert; Stealth/Shadow spies rarely expose the sender.

### Rails & events
- `/build Rail`: 8 funds (6 with Industry Lv2), 5 mp. Connects two adjacent owned tiles for supply.
- **Random events**: 10% chance per turn of a small bonus (+4 funds or +1 settlement growth).

## 6. Campaign map visuals

- **Biome tints**: subtle cartographic colors across all 17 painted `.rsm` maps, **exclusive to Campaign**.
- **Occupied territories**: tinted interiors framed by smooth 2D chamfer-BFS outer nation borders with clean internal seams.
- **Icons**: flat circular badges placed inside territory boundaries, including Command Post, Repair Depot, Ammo Camp, Research Center, and amber-ringed Nuclear Silo.

## Campaign commands

| Command | Purpose |
|---------|---------|
| `/campaign [view]` | Status, full rules Guide, or Tech tree |
| `/build <item> [territory] [to_territory]` | Settlements, buildings, upgrades, Repair, Repair All, Demolish (50% refund), rails |
| `/research <branch>` | Advance Military / Industry / Defense (Lv1–Lv3) |
| `/strike <target>` | Conventional bombing run |
| `/nuke <target> <tier>` | Nuclear Bomber or Missile |
| `/spy <action> [player] [territory]` | Public dossier, covert intel, or sabotage |

See the [Commands Reference](commands.md) for full parameter details. Campaign state is never exposed to public realtime analysis; hidden spy operations and private intel remain confidential.
