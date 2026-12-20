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
/// Turns held uncaptured before a settlement auto-upgrades one tier.
pub const SETTLEMENT_AUTO_UPGRADE_TURNS: u8 = 4;
/// Maximum attack die sides allowed (including capped manpower bonus).
pub const MAX_ATTACK_SIDES: u32 = 9;
/// Cost of launching a bombing strike.
pub const BOMBER_FUNDS_COST: u32 = 14;
pub const BOMBER_MANPOWER_COST: u32 = 10;
/// Cost of building a rail connection between two adjacent owned tiles.
pub const RAIL_FUNDS_COST: u32 = 8;
pub const RAIL_MANPOWER_COST: u32 = 5;
/// Cost of founding or upgrading a settlement with funds.
pub const TOWN_FUNDS_COST: u32 = 6;
pub const CITY_FUNDS_COST: u32 = 10;
pub const METROPOLIS_FUNDS_COST: u32 = 16;

/// Settlement tier on a territory (`Town` -> `City` -> `Metropolis`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettlementTier {
    #[default]
    Town,
    City,
    Metropolis,
}

impl SettlementTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Town => "Town",
            Self::City => "City",
            Self::Metropolis => "Metropolis",
        }
    }

    pub fn income_per_turn(self) -> u32 {
        match self {
            Self::Town => 2,
            Self::City => 4,
            Self::Metropolis => 7,
        }
    }

    /// Manpower contribution (`Town` base 10, `City` +20% = 12, `Metropolis` +30% = 13).
    pub fn manpower_bonus(self) -> u32 {
        match self {
            Self::Town => 10,
            Self::City => 12,
            Self::Metropolis => 13,
        }
    }

    pub fn defense_bonus(self) -> u32 {
        match self {
            Self::Town => 0,
            Self::City => 1,
            Self::Metropolis => 2,
        }
    }

    pub fn upgrade(self) -> Option<Self> {
        match self {
            Self::Town => Some(Self::City),
            Self::City => Some(Self::Metropolis),
            Self::Metropolis => None,
        }
    }

    pub fn degrade(self) -> Self {
        match self {
            Self::Metropolis => Self::City,
            Self::City => Self::Town,
            Self::Town => Self::Town,
        }
    }

    pub fn upgrade_funds_cost(self) -> Option<u32> {
        match self {
            Self::Town => Some(CITY_FUNDS_COST),
            Self::City => Some(METROPOLIS_FUNDS_COST),
            Self::Metropolis => None,
        }
    }
}

/// Persistent settlement record attached to a territory ID.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementState {
    pub tier: SettlementTier,
    #[serde(default)]
    pub turns_held: u8,
}

/// Building type occupying a territory's single building slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildingKind {
    Factory,
    Fort,
    Airport,
    AntiAir,
}

impl BuildingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Factory => "Factory",
            Self::Fort => "Fort",
            Self::Airport => "Airport",
            Self::AntiAir => "Anti-Air",
        }
    }

    pub fn funds_cost(self) -> u32 {
        match self {
            Self::Factory => 12,
            Self::Fort => 10,
            Self::Airport => 16,
            Self::AntiAir => 12,
        }
    }

    pub fn manpower_cost(self) -> u32 {
        match self {
            Self::Factory => 10,
            Self::Fort => 15,
            Self::Airport => 10,
            Self::AntiAir => 10,
        }
    }

    /// Repair cost is 50% of construction funds cost.
    pub fn repair_cost(self) -> u32 {
        self.funds_cost() / 2
    }
}

/// Persistent building record occupying a territory's single building slot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildingState {
    pub kind: BuildingKind,
    #[serde(default = "default_level")]
    pub level: u8,
    #[serde(default)]
    pub damaged: bool,
}

fn default_level() -> u8 {
    1
}

/// Per-nation economy and temporary bombing status.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NationEconomy {
    #[serde(default)]
    pub funds: u32,
    #[serde(default)]
    pub manpower: u32,
    #[serde(default)]
    pub bombing_penalty_turns: u8,
}

/// Persistent per-game state for `Feature::Campaign`, stored inside `LegacySave.extra["campaign"]`
/// so classic Riskrieg and Java saves stay 100% backwards-compatible.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CampaignState {
    /// Consecutive disconnected turns per territory ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disconnected_turns: BTreeMap<String, u8>,
    /// Optional explicit protected territories (in addition to undamaged Airports).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub protected_territories: BTreeSet<String>,
    /// Per-territory settlements (`Town` / `City` / `Metropolis`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settlements: BTreeMap<String, SettlementState>,
    /// Per-territory single building slot (`Factory` / `Fort` / `Airport` / `AntiAir`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buildings: BTreeMap<String, BuildingState>,
    /// Per-nation economy keyed by nation ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub economy: BTreeMap<String, NationEconomy>,
    /// Player-built rail links between adjacent territory pairs (normalized `(min, max)`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub rails: BTreeSet<(String, String)>,
}

impl CampaignState {
    pub fn is_empty(&self) -> bool {
        self.disconnected_turns.is_empty()
            && self.protected_territories.is_empty()
            && self.settlements.is_empty()
            && self.buildings.is_empty()
            && self.economy.is_empty()
            && self.rails.is_empty()
    }

    pub fn economy_mut(&mut self, nation_id: &str) -> &mut NationEconomy {
        self.economy.entry(nation_id.to_owned()).or_default()
    }

    pub fn normalize_rail(a: &str, b: &str) -> (String, String) {
        if a <= b {
            (a.to_owned(), b.to_owned())
        } else {
            (b.to_owned(), a.to_owned())
        }
    }

    /// Computes a nation's expected funds income per turn from owned tiles, settlements, and factories.
    pub fn calc_income(&self, nation_id: &str, claims: &[LegacyClaim]) -> u32 {
        let mut owned = 0u32;
        let mut bonus = 0u32;
        for c in claims {
            if c.identifier.id != nation_id {
                continue;
            }
            owned += 1;
            let tid = c.territory.identity.raw_value.as_str();
            if let Some(s) = self.settlements.get(tid) {
                bonus += s.tier.income_per_turn();
            }
            if let Some(b) = self.buildings.get(tid) {
                if !b.damaged && b.kind == BuildingKind::Factory {
                    bonus += 5 * u32::from(b.level.max(1));
                }
            }
        }
        (owned / 2).max(2) + bonus
    }

    /// Computes a nation's manpower pool from base + settlements (no runaway scaling).
    pub fn calc_manpower(&self, nation_id: &str, claims: &[LegacyClaim]) -> u32 {
        let mut pool = 10u32;
        for c in claims {
            if c.identifier.id != nation_id {
                continue;
            }
            let tid = c.territory.identity.raw_value.as_str();
            if let Some(s) = self.settlements.get(tid) {
                pool += s.tier.manpower_bonus();
            }
        }
        pool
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
/// AND undamaged `Airport` tiles across connected owned territories (using map edges + rails).
///
/// If a nation owns no capital (for example in Brawl), every owned territory counts as supplied.
pub fn compute_supply_status(
    nation_id: &str,
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
) -> SupplyStatus {
    compute_supply_status_with_campaign(nation_id, claims, adjacency, None)
}

/// Full supply BFS taking `CampaignState` (`Airport` supply hubs + player-built `rails`) into account.
pub fn compute_supply_status_with_campaign(
    nation_id: &str,
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
    campaign: Option<&CampaignState>,
) -> SupplyStatus {
    let mut owned: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut supplied: BTreeSet<String> = BTreeSet::new();
    let mut has_capital = false;

    for c in claims {
        if c.identifier.id != nation_id {
            continue;
        }
        let tid = &c.territory.identity.raw_value;
        owned.insert(tid.clone());
        let is_cap = c.territory.territory_type == TerritoryType::Capital;
        if is_cap {
            has_capital = true;
            if supplied.insert(tid.clone()) {
                queue.push_back(tid.clone());
            }
        }
        if let Some(camp) = campaign {
            let is_airport = camp
                .buildings
                .get(tid)
                .is_some_and(|b| !b.damaged && b.kind == BuildingKind::Airport);
            if (is_airport || camp.protected_territories.contains(tid))
                && supplied.insert(tid.clone())
            {
                queue.push_back(tid.clone());
            }
        }
    }

    // Modes without capitals (e.g. Brawl) treat all territories as supplied.
    if !has_capital {
        return SupplyStatus {
            supplied: owned,
            unsupplied: BTreeSet::new(),
        };
    }

    // Build rail lookup for this nation's owned tiles.
    let mut rail_links: HashMap<&str, Vec<&str>> = HashMap::new();
    if let Some(camp) = campaign {
        for (a, b) in &camp.rails {
            if owned.contains(a) && owned.contains(b) {
                rail_links.entry(a.as_str()).or_default().push(b.as_str());
                rail_links.entry(b.as_str()).or_default().push(a.as_str());
            }
        }
    }

    while let Some(cur) = queue.pop_front() {
        if let Some(neighbors) = adjacency.neighbors(&cur) {
            for nb in neighbors {
                if owned.contains(nb) && supplied.insert(nb.clone()) {
                    queue.push_back(nb.clone());
                }
            }
        }
        if let Some(linked) = rail_links.get(cur.as_str()) {
            for &nb in linked {
                if supplied.insert(nb.to_owned()) {
                    queue.push_back(nb.to_owned());
                }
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
    compute_all_unsupplied_with_campaign(claims, adjacency, None)
}

/// Computes unsupplied territories across all nations factoring in `Airport` hubs and `rails`.
pub fn compute_all_unsupplied_with_campaign(
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
    campaign: Option<&CampaignState>,
) -> BTreeSet<String> {
    let mut nation_ids: BTreeSet<&str> = BTreeSet::new();
    for c in claims {
        nation_ids.insert(c.identifier.id.as_str());
    }
    let mut out = BTreeSet::new();
    for nid in nation_ids {
        let status = compute_supply_status_with_campaign(nid, claims, adjacency, campaign);
        out.extend(status.unsupplied);
    }
    out
}

/// Summary returned when ticking a nation's `Campaign` turn state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CampaignTurnReport {
    pub collapsed: Vec<String>,
    pub upgraded_settlements: Vec<(String, SettlementTier)>,
    pub income_gained: u32,
    pub event_note: Option<String>,
}

/// Advances supply-line collapse counters for `nation_id` (simple Phase 1 helper).
pub fn tick_nation_supply(
    nation_id: &str,
    claims: &mut Vec<LegacyClaim>,
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
) -> Vec<String> {
    let status = compute_supply_status_with_campaign(nation_id, claims, adjacency, Some(state));

    for tid in &status.supplied {
        state.disconnected_turns.remove(tid);
    }

    let mut collapsed = Vec::new();
    for tid in &status.unsupplied {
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
            if let Some(s) = state.settlements.get_mut(tid) {
                s.tier = s.tier.degrade();
                s.turns_held = 0;
            }
            if let Some(b) = state.buildings.get_mut(tid) {
                b.damaged = true;
            }
        }
    }
    collapsed
}

/// Full end-of-turn `Campaign` tick: supply collapse, economy payout, settlement growth,
/// bombing penalty decay, and rare small positive event (10% chance, never ruins a game).
pub fn tick_nation_campaign_turn(
    nation_id: &str,
    claims: &mut Vec<LegacyClaim>,
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
    rng: &mut impl Rng,
) -> CampaignTurnReport {
    let collapsed = tick_nation_supply(nation_id, claims, state, adjacency);

    // Economy payout + manpower refresh.
    let income = state.calc_income(nation_id, claims);
    let manpower = state.calc_manpower(nation_id, claims);
    let econ = state.economy_mut(nation_id);
    econ.funds = econ.funds.saturating_add(income);
    econ.manpower = manpower;
    econ.bombing_penalty_turns = econ.bombing_penalty_turns.saturating_sub(1);

    // Advance settlement auto-upgrade timers on owned tiles.
    let owned: BTreeSet<String> = claims
        .iter()
        .filter(|c| c.identifier.id == nation_id)
        .map(|c| c.territory.identity.raw_value.clone())
        .collect();
    let mut upgraded_settlements = Vec::new();
    for tid in &owned {
        if let Some(s) = state.settlements.get_mut(tid) {
            if let Some(next_tier) = s.tier.upgrade() {
                s.turns_held = s.turns_held.saturating_add(1);
                if s.turns_held >= SETTLEMENT_AUTO_UPGRADE_TURNS {
                    s.tier = next_tier;
                    s.turns_held = 0;
                    upgraded_settlements.push((tid.clone(), next_tier));
                }
            }
        }
    }

    // Small, capped random event (10% chance): keeps games lively without unfair RNG swings.
    let event_note = if !owned.is_empty() && rng.gen_range(0..10u8) == 0 {
        if rng.gen_bool(0.5) {
            state.economy_mut(nation_id).funds =
                state.economy_mut(nation_id).funds.saturating_add(4);
            Some("Trade boom: +4 funds.".to_owned())
        } else {
            let pick = owned.iter().next().cloned();
            if let Some(tid) = pick {
                if let Some(s) = state.settlements.get_mut(&tid) {
                    s.turns_held = s.turns_held.saturating_add(1);
                }
            }
            Some("Infrastructure push: +1 settlement growth.".to_owned())
        }
    } else {
        None
    };

    CampaignTurnReport {
        collapsed,
        upgraded_settlements,
        income_gained: income,
        event_note,
    }
}

/// Applies capture side effects on a territory (`settlement` degrades 1 tier, building becomes
/// damaged instead of disappearing, disconnected timer resets).
pub fn on_territory_captured(state: &mut CampaignState, territory_id: &str) {
    state.disconnected_turns.remove(territory_id);
    if let Some(s) = state.settlements.get_mut(territory_id) {
        s.tier = s.tier.degrade();
        s.turns_held = 0;
    }
    if let Some(b) = state.buildings.get_mut(territory_id) {
        b.damaged = true;
    }
}

/// Result of launching a bombing strike against an enemy territory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StrikeOutcome {
    Intercepted,
    Hit {
        target: String,
        effect: String,
        claim_penalty_applied: bool,
    },
}

/// Executes a bombing strike from `attacker_nation_id` against `target_tid` owned by `defender_nation_id`.
/// Deducts funds + manpower up front; Anti-Air on target or adjacent defender tiles reduces hit chance
/// from 80% to 35%.
pub fn execute_bombing_strike(
    attacker_nation_id: &str,
    defender_nation_id: &str,
    target_tid: &str,
    claims: &[LegacyClaim],
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
    rng: &mut impl Rng,
) -> Result<StrikeOutcome, String> {
    if attacker_nation_id == defender_nation_id {
        return Err("You cannot bomb your own territory.".to_owned());
    }
    let owner_ok = claims.iter().any(|c| {
        c.territory.identity.raw_value == target_tid && c.identifier.id == defender_nation_id
    });
    if !owner_ok {
        return Err("Target territory is not owned by an enemy.".to_owned());
    }

    let econ = state.economy_mut(attacker_nation_id);
    if econ.funds < BOMBER_FUNDS_COST {
        return Err(format!(
            "Not enough funds (need {BOMBER_FUNDS_COST}, have {}).",
            econ.funds
        ));
    }
    if econ.manpower < BOMBER_MANPOWER_COST {
        return Err(format!(
            "Not enough manpower (need {BOMBER_MANPOWER_COST}, have {}).",
            econ.manpower
        ));
    }
    econ.funds -= BOMBER_FUNDS_COST;
    econ.manpower -= BOMBER_MANPOWER_COST;

    // Check AA shield on target or any adjacent defender tile.
    let mut aa_shielded = state
        .buildings
        .get(target_tid)
        .is_some_and(|b| !b.damaged && b.kind == BuildingKind::AntiAir);
    if !aa_shielded {
        if let Some(neighbors) = adjacency.neighbors(target_tid) {
            for nb in neighbors {
                let is_def_tile = claims.iter().any(|c| {
                    c.territory.identity.raw_value == *nb && c.identifier.id == defender_nation_id
                });
                if is_def_tile
                    && state
                        .buildings
                        .get(nb)
                        .is_some_and(|b| !b.damaged && b.kind == BuildingKind::AntiAir)
                {
                    aa_shielded = true;
                    break;
                }
            }
        }
    }

    let hit_chance = if aa_shielded { 35u32 } else { 80u32 };
    if rng.gen_range(0..100u32) >= hit_chance {
        return Ok(StrikeOutcome::Intercepted);
    }

    let mut effects = Vec::new();
    if let Some(b) = state.buildings.get_mut(target_tid) {
        if !b.damaged {
            b.damaged = true;
            effects.push(format!("{} damaged (50% repair cost)", b.kind.as_str()));
        }
    }
    if let Some(s) = state.settlements.get_mut(target_tid) {
        let prev = s.tier;
        s.tier = s.tier.degrade();
        s.turns_held = 0;
        if s.tier != prev {
            effects.push(format!(
                "settlement degraded ({} -> {})",
                prev.as_str(),
                s.tier.as_str()
            ));
        }
    }
    let def_econ = state.economy_mut(defender_nation_id);
    def_econ.bombing_penalty_turns = def_econ.bombing_penalty_turns.saturating_add(1).min(2);
    if effects.is_empty() {
        effects.push("infrastructure disrupted (-1 claim next turn)".to_owned());
    }

    Ok(StrikeOutcome::Hit {
        target: target_tid.to_owned(),
        effect: effects.join(", "),
        claim_penalty_applied: true,
    })
}

/// Attack resolver for `Feature::Campaign`: combines Riskrieg flanking rolls,
/// `.rsm` biome defense bonuses, settlement/fort/factory defense (hard-capped at `d10`),
/// capped manpower bonus, and supply-line penalties.
pub struct CampaignAttack<'a> {
    pub biomes: &'a HashMap<String, Biome>,
    pub unsupplied: &'a BTreeSet<String>,
    pub state: &'a CampaignState,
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
        let mut adjacent_fort = false;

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
                    if self
                        .state
                        .buildings
                        .get(neighbor)
                        .is_some_and(|b| !b.damaged && b.kind == BuildingKind::Fort)
                    {
                        adjacent_fort = true;
                    }
                }
            }
        }

        // Combined defense modifiers: biome + settlement + building + adjacent fort, capped at d10.
        let biome = self
            .biomes
            .get(territory_id)
            .copied()
            .unwrap_or(Biome::Plains);
        let mut bonus = biome_defense_bonus(biome);
        if let Some(s) = self.state.settlements.get(territory_id) {
            bonus += s.tier.defense_bonus();
        }
        if let Some(b) = self.state.buildings.get(territory_id) {
            if !b.damaged && matches!(b.kind, BuildingKind::Factory | BuildingKind::Fort) {
                bonus += 1;
            }
        }
        if adjacent_fort {
            bonus += 1;
        }

        if defending_capital {
            defense_sides = defense_sides.saturating_add(bonus);
        } else {
            defense_sides = defense_sides.saturating_add(bonus).min(MAX_DEFENSE_SIDES);
        }

        // Capped manpower advantage (+1 attack side only if >= 1.5x defender manpower).
        let atk_mp = self
            .state
            .economy
            .get(attacker_id)
            .map(|e| e.manpower)
            .unwrap_or(10);
        let def_mp = self
            .state
            .economy
            .get(defender_id)
            .map(|e| e.manpower)
            .unwrap_or(10);
        if atk_mp * 2 >= def_mp * 3 && atk_mp > def_mp {
            attack_sides = attack_sides.saturating_add(1).min(MAX_ATTACK_SIDES);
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
