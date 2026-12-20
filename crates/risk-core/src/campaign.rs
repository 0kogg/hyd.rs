use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use rand::Rng;
use risk_map::{AdjacencyTable, Biome};
use serde::{Deserialize, Serialize};

use crate::game::{AttackResolver, Dice};
use crate::legacy::{GameConstants, LegacyClaim, TerritoryType};

/// Consecutive disconnected turns before an unsupplied territory collapses to unclaimed.
pub const SUPPLY_COLLAPSE_TURNS: u8 = 3;
/// Maximum defense die sides allowed after combining terrain, settlements, forts, and modifiers.
pub const MAX_DEFENSE_SIDES: u32 = 10;

/// Persistent per-game state for `Feature::Campaign`, stored inside `LegacySave.extra["campaign"]`
/// so classic Riskrieg and Java saves stay 100% backwards-compatible.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CampaignState {
    /// Consecutive disconnected turns per territory ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disconnected_turns: BTreeMap<String, u8>,
    /// Territories protected from supply collapse (for Phase 2 Airports).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub protected_territories: BTreeSet<String>,
}

impl CampaignState {
    pub fn is_empty(&self) -> bool {
        self.disconnected_turns.is_empty() && self.protected_territories.is_empty()
    }
}

/// Defense die-side bonus for a `.rsm` territory biome.
pub fn biome_defense_bonus(biome: Biome) -> u32 {
    match biome {
        Biome::Plains => 0,
        Biome::Forest => 1,
        Biome::Hills => 2,
        Biome::Mountain => 3,
        Biome::Urban => 1,
        Biome::Desert => 0,
    }
}

/// Supply BFS result for a single nation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SupplyStatus {
    pub supplied: BTreeSet<String>,
    pub unsupplied: BTreeSet<String>,
}

/// Computes supply reachability for `nation_id` via BFS from all owned capitals
/// across connected owned territories (using land, sea, strait, and rail edges).
///
/// If a nation owns no capital (for example in Brawl), every owned territory counts as supplied.
pub fn compute_supply_status(
    nation_id: &str,
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
) -> SupplyStatus {
    let mut owned: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut supplied: BTreeSet<String> = BTreeSet::new();

    for c in claims {
        if c.identifier.id != nation_id {
            continue;
        }
        let tid = &c.territory.identity.raw_value;
        owned.insert(tid.clone());
        if c.territory.territory_type == TerritoryType::Capital && supplied.insert(tid.clone()) {
            queue.push_back(tid.clone());
        }
    }

    // Modes without capitals (e.g. Brawl) treat all territories as supplied.
    if queue.is_empty() {
        return SupplyStatus {
            supplied: owned,
            unsupplied: BTreeSet::new(),
        };
    }

    while let Some(cur) = queue.pop_front() {
        let Some(neighbors) = adjacency.neighbors(&cur) else {
            continue;
        };
        for nb in neighbors {
            if owned.contains(nb) && supplied.insert(nb.clone()) {
                queue.push_back(nb.clone());
            }
        }
    }

    let unsupplied = owned.difference(&supplied).cloned().collect();
    SupplyStatus {
        supplied,
        unsupplied,
    }
}

/// Computes the union of unsupplied territory IDs across all nations present in `claims`.
pub fn compute_all_unsupplied(
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
) -> BTreeSet<String> {
    let mut nation_ids: BTreeSet<&str> = BTreeSet::new();
    for c in claims {
        nation_ids.insert(c.identifier.id.as_str());
    }
    let mut out = BTreeSet::new();
    for nid in nation_ids {
        let status = compute_supply_status(nid, claims, adjacency);
        out.extend(status.unsupplied);
    }
    out
}

/// Advances supply collapse counters for `nation_id` at the end of their turn.
///
/// Reconnected territories reset to `0`. Territories disconnected for
/// `SUPPLY_COLLAPSE_TURNS` consecutive turns (and not protected by an Airport)
/// are removed from `claims` and returned.
pub fn tick_nation_supply(
    nation_id: &str,
    claims: &mut Vec<LegacyClaim>,
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
) -> Vec<String> {
    let status = compute_supply_status(nation_id, claims, adjacency);

    // Clear counters for reconnected owned territories.
    for tid in &status.supplied {
        state.disconnected_turns.remove(tid);
    }

    let mut collapsed = Vec::new();
    for tid in &status.unsupplied {
        if state.protected_territories.contains(tid) {
            state.disconnected_turns.remove(tid);
            continue;
        }
        let turns = state.disconnected_turns.entry(tid.clone()).or_insert(0);
        *turns = turns.saturating_add(1);
        if *turns >= SUPPLY_COLLAPSE_TURNS {
            collapsed.push(tid.clone());
        }
    }

    if !collapsed.is_empty() {
        let dropped: BTreeSet<&str> = collapsed.iter().map(String::as_str).collect();
        claims.retain(|c| {
            !(c.identifier.id == nation_id
                && dropped.contains(c.territory.identity.raw_value.as_str()))
        });
        for tid in &collapsed {
            state.disconnected_turns.remove(tid);
        }
    }
    collapsed
}

/// Attack resolver for `Feature::Campaign`: combines Riskrieg flanking rolls,
/// `.rsm` biome defense bonuses (hard-capped at `d10`), and supply-line penalties.
pub struct CampaignAttack<'a> {
    pub biomes: &'a HashMap<String, Biome>,
    pub unsupplied: &'a BTreeSet<String>,
}

impl AttackResolver for CampaignAttack<'_> {
    fn success(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        constants: GameConstants,
        rng: &mut impl Rng,
    ) -> bool {
        if attacker_id == defender_id {
            return false;
        }
        let Some(target) = claims
            .iter()
            .find(|c| c.territory.identity.raw_value == territory_id)
        else {
            return false;
        };
        if target.identifier.id != defender_id {
            return false;
        }

        let defending_capital = target.territory.territory_type == TerritoryType::Capital;
        let Some(neighbors) = adjacency.neighbors(territory_id) else {
            return false;
        };

        let mut claim_by_territory: HashMap<&str, (&str, TerritoryType)> =
            HashMap::with_capacity(claims.len());
        for c in claims {
            claim_by_territory.insert(
                c.territory.identity.raw_value.as_str(),
                (c.identifier.id.as_str(), c.territory.territory_type),
            );
        }

        let mut attack_rolls: u32 = 1;
        let mut defense_rolls: u32 = 1;
        let mut attack_sides: u32 = 8;
        let mut defense_sides: u32 = 6;
        let mut has_supplied_attacker = false;

        for neighbor in neighbors {
            if let Some(&(owner, ttype)) = claim_by_territory.get(neighbor.as_str()) {
                if owner == attacker_id {
                    if !self.unsupplied.contains(neighbor) {
                        has_supplied_attacker = true;
                    }
                    if ttype == TerritoryType::Capital {
                        attack_rolls += 1 + constants.capital_attack_bonus;
                    } else {
                        attack_rolls += 1;
                    }
                } else if owner == defender_id {
                    defense_rolls += 1;
                    if defending_capital {
                        defense_sides += 1 + constants.capital_defense_bonus;
                    }
                }
            }
        }

        // Biome terrain defense bonus, capped at MAX_DEFENSE_SIDES (d10) for non-capital tiles.
        let biome = self
            .biomes
            .get(territory_id)
            .copied()
            .unwrap_or(Biome::Plains);
        let terrain_bonus = biome_defense_bonus(biome);
        if defending_capital {
            defense_sides = defense_sides.saturating_add(terrain_bonus);
        } else {
            defense_sides = defense_sides
                .saturating_add(terrain_bonus)
                .min(MAX_DEFENSE_SIDES);
        }

        // Unsupplied combat penalties.
        if !has_supplied_attacker {
            attack_sides = attack_sides.saturating_sub(2).max(6);
        }
        if self.unsupplied.contains(territory_id) {
            defense_sides = defense_sides.saturating_sub(1).max(4);
        }

        let attacker_max = Dice {
            sides: attack_sides,
            amount: attack_rolls,
        }
        .roll_max(rng);
        let defender_max = Dice {
            sides: defense_sides,
            amount: defense_rolls,
        }
        .roll_max(rng);
        attacker_max > defender_max
    }
}
