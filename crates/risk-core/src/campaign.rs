use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use rand::Rng;
use risk_map::{AdjacencyTable, Biome};
use serde::{Deserialize, Serialize};

use crate::game::{roll_combat, AttackResolver, CombatDice, Dice};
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
/// Research Center upgrade costs (`Lv2`, `Lv3` Nuclear Silo) and silo upkeep.
pub const RESEARCH_LV2_FUNDS_COST: u32 = 14;
pub const RESEARCH_LV3_FUNDS_COST: u32 = 18;
pub const SILO_UPKEEP_PER_TURN: u32 = 3;
/// Nuclear weapon launch costs.
pub const NUKE_BOMBER_FUNDS_COST: u32 = 22;
pub const NUKE_BOMBER_MANPOWER_COST: u32 = 15;
pub const NUKE_MISSILE_FUNDS_COST: u32 = 34;
pub const NUKE_MISSILE_MANPOWER_COST: u32 = 20;
pub const NUKE_STEALTH_FUNDS_COST: u32 = 48;
pub const NUKE_STEALTH_MANPOWER_COST: u32 = 25;
/// Generous ammo defaults and light usage costs (never soft-locks turns).
pub const STARTING_AMMO: u32 = 12;
pub const BASE_AMMO_PER_TURN: u32 = 6;
pub const MAX_AMMO: u32 = 60;
pub const STRIKE_AMMO_COST: u32 = 4;
pub const NUKE_BOMBER_AMMO_COST: u32 = 8;
pub const NUKE_MISSILE_AMMO_COST: u32 = 12;
pub const NUKE_STEALTH_AMMO_COST: u32 = 16;
/// Spy Center upgrade costs (`Lv2` Stealth Spies, `Lv3` Shadow Network).
pub const SPY_LV2_FUNDS_COST: u32 = 12;
pub const SPY_LV3_FUNDS_COST: u32 = 16;
/// Espionage operation costs.
pub const SPY_INTEL_FUNDS_COST: u32 = 5;
pub const SPY_INTEL_MANPOWER_COST: u32 = 3;
pub const SPY_SABOTAGE_TILE_FUNDS_COST: u32 = 12;
pub const SPY_SABOTAGE_TILE_MANPOWER_COST: u32 = 8;
pub const SPY_SABOTAGE_RESEARCH_FUNDS_COST: u32 = 14;
pub const SPY_SABOTAGE_RESEARCH_MANPOWER_COST: u32 = 10;
pub const SPY_COUNTER_INTEL_FUNDS_COST: u32 = 8;
pub const SPY_COUNTER_INTEL_MANPOWER_COST: u32 = 6;
/// 3-branch tech tree funds costs (`Lv1`, `Lv2`, `Lv3`).
pub const TECH_LV1_COST: u32 = 10;
pub const TECH_LV2_COST: u32 = 14;
pub const TECH_LV3_COST: u32 = 18;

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

    /// Passive civilian population bonus contributing to taxes and manpower ceiling.
    pub fn population_bonus(self) -> u32 {
        match self {
            Self::Town => 8,
            Self::City => 16,
            Self::Metropolis => 26,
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
    CommandPost,
    RepairDepot,
    ResearchCenter,
    AmmoCamp,
    SpyCenter,
}

impl BuildingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Factory => "Factory",
            Self::Fort => "Fort",
            Self::Airport => "Airport",
            Self::AntiAir => "Anti-Air",
            Self::CommandPost => "Command Post",
            Self::RepairDepot => "Repair Depot",
            Self::ResearchCenter => "Research Center",
            Self::AmmoCamp => "Ammo Camp",
            Self::SpyCenter => "Spy Center",
        }
    }

    pub fn display_with_level(self, level: u8) -> String {
        match self {
            Self::ResearchCenter => {
                if level >= 3 {
                    "Nuclear Silo (Lv3)".to_owned()
                } else {
                    format!("Research Center (Lv{})", level.max(1))
                }
            }
            Self::SpyCenter => match level.max(1) {
                1 => "Spy Center (Lv1 Normal)".to_owned(),
                2 => "Spy Center (Lv2 Stealth)".to_owned(),
                _ => "Spy Center (Lv3 Shadow)".to_owned(),
            },
            _ => self.as_str().to_owned(),
        }
    }

    pub fn funds_cost(self) -> u32 {
        match self {
            Self::Factory => 12,
            Self::Fort => 10,
            Self::Airport => 16,
            Self::AntiAir => 12,
            Self::CommandPost => 8,
            Self::RepairDepot => 10,
            Self::ResearchCenter => 14,
            Self::AmmoCamp => 8,
            Self::SpyCenter => 12,
        }
    }

    pub fn manpower_cost(self) -> u32 {
        match self {
            Self::Factory => 10,
            Self::Fort => 15,
            Self::Airport => 10,
            Self::AntiAir => 10,
            Self::CommandPost => 8,
            Self::RepairDepot => 8,
            Self::ResearchCenter => 12,
            Self::AmmoCamp => 6,
            Self::SpyCenter => 8,
        }
    }

    /// Repair cost is 50% of construction funds cost.
    pub fn repair_cost(self) -> u32 {
        self.funds_cost() / 2
    }

    /// Salvage/demolish refund is 50% of construction funds cost.
    pub fn demolish_refund(self) -> u32 {
        self.funds_cost() / 2
    }

    /// Next upgrade cost for multi-level buildings (`ResearchCenter`, `SpyCenter`).
    pub fn upgrade_cost(self, current_level: u8) -> Option<u32> {
        match self {
            Self::ResearchCenter => match current_level {
                0 | 1 => Some(RESEARCH_LV2_FUNDS_COST),
                2 => Some(RESEARCH_LV3_FUNDS_COST),
                _ => None,
            },
            Self::SpyCenter => match current_level {
                0 | 1 => Some(SPY_LV2_FUNDS_COST),
                2 => Some(SPY_LV3_FUNDS_COST),
                _ => None,
            },
            _ => None,
        }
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

/// 3-branch Campaign technology tree (`Lv0 -> Lv1 -> Lv2 -> Lv3`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TechBranch {
    Military,
    Industry,
    Defense,
}

impl TechBranch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Military => "Military",
            Self::Industry => "Industry",
            Self::Defense => "Defense",
        }
    }

    pub fn cost_for_level(level: u8) -> Option<u32> {
        match level {
            1 => Some(TECH_LV1_COST),
            2 => Some(TECH_LV2_COST),
            3 => Some(TECH_LV3_COST),
            _ => None,
        }
    }
}

/// Unlocked tech levels per nation (`0..=3` per branch).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NationTech {
    #[serde(default)]
    pub military: u8,
    #[serde(default)]
    pub industry: u8,
    #[serde(default)]
    pub defense: u8,
}

impl NationTech {
    pub fn level(self, branch: TechBranch) -> u8 {
        match branch {
            TechBranch::Military => self.military,
            TechBranch::Industry => self.industry,
            TechBranch::Defense => self.defense,
        }
    }

    pub fn set_level(&mut self, branch: TechBranch, lv: u8) {
        match branch {
            TechBranch::Military => self.military = lv,
            TechBranch::Industry => self.industry = lv,
            TechBranch::Defense => self.defense = lv,
        }
    }
}

fn default_starting_ammo() -> u32 {
    STARTING_AMMO
}

/// Per-nation economy, civilian population, ammo supply, tech levels, and bombing status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NationEconomy {
    #[serde(default)]
    pub funds: u32,
    #[serde(default)]
    pub manpower: u32,
    #[serde(default)]
    pub population: u32,
    #[serde(default = "default_starting_ammo")]
    pub ammo: u32,
    #[serde(default)]
    pub tech: NationTech,
    #[serde(default)]
    pub bombing_penalty_turns: u8,
    #[serde(default)]
    pub spy_ops_used: u8,
    #[serde(default)]
    pub counter_intel_turns: u8,
}

impl Default for NationEconomy {
    fn default() -> Self {
        Self {
            funds: 0,
            manpower: 0,
            population: 0,
            ammo: STARTING_AMMO,
            tech: NationTech::default(),
            bombing_penalty_turns: 0,
            spy_ops_used: 0,
            counter_intel_turns: 0,
        }
    }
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

    /// Computes a nation's civilian population from base, territory count, and settlements.
    pub fn calc_population(&self, nation_id: &str, claims: &[LegacyClaim]) -> u32 {
        let mut owned = 0u32;
        let mut pop = 10u32;
        for c in claims {
            if c.identifier.id != nation_id {
                continue;
            }
            owned += 1;
            let tid = c.territory.identity.raw_value.as_str();
            if let Some(s) = self.settlements.get(tid) {
                pop += s.tier.population_bonus();
            }
        }
        pop + owned / 3
    }

    /// Computes a nation's ammo gained per turn (generous baseline + factories + ammo camps).
    pub fn calc_ammo_income(&self, nation_id: &str, claims: &[LegacyClaim]) -> u32 {
        let mut ammo = BASE_AMMO_PER_TURN;
        for c in claims {
            if c.identifier.id != nation_id {
                continue;
            }
            let tid = c.territory.identity.raw_value.as_str();
            if let Some(b) = self.buildings.get(tid) {
                if !b.damaged {
                    match b.kind {
                        BuildingKind::Factory => ammo += 4,
                        BuildingKind::AmmoCamp => ammo += 8,
                        _ => {}
                    }
                }
            }
        }
        ammo
    }

    /// Returns a nation's unlocked tech levels (defaults to Lv0 in all branches).
    pub fn tech_of(&self, nation_id: &str) -> NationTech {
        self.economy
            .get(nation_id)
            .map(|e| e.tech)
            .unwrap_or_default()
    }

    /// Computes a nation's expected funds income per turn from owned tiles, settlements, factories,
    /// passive civilian taxes (capped at +6), and Industry Lv1 (+2).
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
        let pop_bonus = (self.calc_population(nation_id, claims) / 20).min(6);
        let tech_bonus = if self.tech_of(nation_id).industry >= 1 {
            2
        } else {
            0
        };
        (owned / 2).max(2) + bonus + pop_bonus + tech_bonus
    }

    /// Computes a nation's manpower pool from base + settlements + civilian bonus.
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
        let pop = self.calc_population(nation_id, claims);
        pool + (pop / 20) * 2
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
    let no_allies = BTreeSet::new();
    compute_supply_status_with_allies(nation_id, claims, adjacency, campaign, &no_allies)
}

/// Full supply BFS factoring in `CampaignState` (`Airport` + `rails`) AND **Allied Supply Transit**
/// (supply may route across connected mutual allies' tiles, while only this nation's tiles appear in
/// `supplied`/`unsupplied`).
pub fn compute_supply_status_with_allies(
    nation_id: &str,
    claims: &[LegacyClaim],
    adjacency: &AdjacencyTable,
    campaign: Option<&CampaignState>,
    allied_nation_ids: &BTreeSet<String>,
) -> SupplyStatus {
    let mut owned: BTreeSet<String> = BTreeSet::new();
    let mut passable: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut supplied: BTreeSet<String> = BTreeSet::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut has_capital = false;

    for c in claims {
        let tid = &c.territory.identity.raw_value;
        if allied_nation_ids.contains(&c.identifier.id) {
            passable.insert(tid.clone());
            continue;
        }
        if c.identifier.id != nation_id {
            continue;
        }
        owned.insert(tid.clone());
        passable.insert(tid.clone());
        let is_cap = c.territory.territory_type == TerritoryType::Capital;
        if is_cap {
            has_capital = true;
            if visited.insert(tid.clone()) {
                supplied.insert(tid.clone());
                queue.push_back(tid.clone());
            }
        }
        if let Some(camp) = campaign {
            let is_airport = camp
                .buildings
                .get(tid)
                .is_some_and(|b| !b.damaged && b.kind == BuildingKind::Airport);
            if (is_airport || camp.protected_territories.contains(tid))
                && visited.insert(tid.clone())
            {
                supplied.insert(tid.clone());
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

    // Build rail lookup across owned + allied passable tiles.
    let mut rail_links: HashMap<&str, Vec<&str>> = HashMap::new();
    if let Some(camp) = campaign {
        for (a, b) in &camp.rails {
            if passable.contains(a) && passable.contains(b) {
                rail_links.entry(a.as_str()).or_default().push(b.as_str());
                rail_links.entry(b.as_str()).or_default().push(a.as_str());
            }
        }
    }

    while let Some(cur) = queue.pop_front() {
        if let Some(neighbors) = adjacency.neighbors(&cur) {
            for nb in neighbors {
                if passable.contains(nb) && visited.insert(nb.clone()) {
                    if owned.contains(nb) {
                        supplied.insert(nb.clone());
                    }
                    queue.push_back(nb.clone());
                }
            }
        }
        if let Some(linked) = rail_links.get(cur.as_str()) {
            for &nb in linked {
                if visited.insert(nb.to_owned()) {
                    if owned.contains(nb) {
                        supplied.insert(nb.to_owned());
                    }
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CampaignTurnReport {
    pub collapsed: Vec<String>,
    pub upgraded_settlements: Vec<(String, SettlementTier)>,
    pub auto_repaired: Vec<String>,
    pub upkeep_paid: u32,
    pub income_gained: u32,
    pub event_note: Option<String>,
}

/// Advances supply-line collapse counters for `nation_id` (Defense Lv3 increases collapse to 4).
pub fn tick_nation_supply(
    nation_id: &str,
    claims: &mut Vec<LegacyClaim>,
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
) -> Vec<String> {
    let status = compute_supply_status_with_campaign(nation_id, claims, adjacency, Some(state));
    let collapse_limit = if state.tech_of(nation_id).defense >= 3 {
        SUPPLY_COLLAPSE_TURNS + 1
    } else {
        SUPPLY_COLLAPSE_TURNS
    };

    for tid in &status.supplied {
        state.disconnected_turns.remove(tid);
    }

    let mut collapsed = Vec::new();
    for tid in &status.unsupplied {
        let turns = state.disconnected_turns.entry(tid.clone()).or_insert(0);
        *turns = turns.saturating_add(1);
        if *turns >= collapse_limit {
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

    // Economy payout + manpower + civilian population + ammo refill + silo upkeep.
    let income = state.calc_income(nation_id, claims);
    let manpower = state.calc_manpower(nation_id, claims);
    let population = state.calc_population(nation_id, claims);
    let ammo_income = state.calc_ammo_income(nation_id, claims);
    let tech = state.tech_of(nation_id);
    let owned: BTreeSet<String> = claims
        .iter()
        .filter(|c| c.identifier.id == nation_id)
        .map(|c| c.territory.identity.raw_value.clone())
        .collect();
    let silo_count = owned
        .iter()
        .filter(|tid| {
            state.buildings.get(*tid).is_some_and(|b| {
                !b.damaged && b.kind == BuildingKind::ResearchCenter && b.level >= 3
            })
        })
        .count() as u32;
    let upkeep = silo_count.saturating_mul(SILO_UPKEEP_PER_TURN);
    let econ = state.economy_mut(nation_id);
    econ.funds = econ.funds.saturating_add(income);
    let upkeep_paid = upkeep.min(econ.funds);
    econ.funds = econ.funds.saturating_sub(upkeep_paid);
    econ.manpower = manpower;
    econ.population = population;
    econ.ammo = econ.ammo.saturating_add(ammo_income).min(MAX_AMMO);
    econ.bombing_penalty_turns = econ.bombing_penalty_turns.saturating_sub(1);
    econ.spy_ops_used = 0;
    econ.counter_intel_turns = econ.counter_intel_turns.saturating_sub(1);

    // Repair Depot auto-repair: each undamaged depot repairs 1 damaged building on self or neighbor.
    let depots: Vec<String> = owned
        .iter()
        .filter(|tid| {
            state
                .buildings
                .get(*tid)
                .is_some_and(|b| !b.damaged && b.kind == BuildingKind::RepairDepot)
        })
        .cloned()
        .collect();
    let mut auto_repaired = Vec::new();
    for depot_tid in depots {
        let mut target: Option<String> = None;
        if state.buildings.get(&depot_tid).is_some_and(|b| b.damaged) {
            target = Some(depot_tid.clone());
        } else if let Some(neighbors) = adjacency.neighbors(&depot_tid) {
            for nb in neighbors {
                if owned.contains(nb) && state.buildings.get(nb).is_some_and(|b| b.damaged) {
                    target = Some(nb.clone());
                    break;
                }
            }
        }
        if let Some(tid) = target {
            if let Some(b) = state.buildings.get_mut(&tid) {
                b.damaged = false;
                auto_repaired.push(tid);
            }
        }
    }

    // Advance settlement auto-upgrade timers on owned tiles.
    let upgrade_turns = if tech.industry >= 3 {
        SETTLEMENT_AUTO_UPGRADE_TURNS - 1
    } else {
        SETTLEMENT_AUTO_UPGRADE_TURNS
    };
    let mut upgraded_settlements = Vec::new();
    for tid in &owned {
        if let Some(s) = state.settlements.get_mut(tid) {
            if let Some(next_tier) = s.tier.upgrade() {
                s.turns_held = s.turns_held.saturating_add(1);
                if s.turns_held >= upgrade_turns {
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
        auto_repaired,
        upkeep_paid,
        income_gained: income,
        event_note,
    }
}

/// Applies capture side effects on a territory (`settlement` degrades 1 tier, building becomes
/// damaged instead of disappearing, multi-level buildings degrade 1 level, disconnected timer resets).
pub fn on_territory_captured(state: &mut CampaignState, territory_id: &str) {
    state.disconnected_turns.remove(territory_id);
    if let Some(s) = state.settlements.get_mut(territory_id) {
        s.tier = s.tier.degrade();
        s.turns_held = 0;
    }
    if let Some(b) = state.buildings.get_mut(territory_id) {
        b.damaged = true;
        if b.level > 1 {
            b.level -= 1;
        }
    }
}

/// Demolishes/salvages a building on `territory_id`, refunding 50% of its construction funds cost.
pub fn demolish_building(
    state: &mut CampaignState,
    nation_id: &str,
    territory_id: &str,
    claims: &[LegacyClaim],
) -> Result<(BuildingKind, u32), String> {
    let owns = claims
        .iter()
        .any(|c| c.identifier.id == nation_id && c.territory.identity.raw_value == territory_id);
    if !owns {
        return Err(format!("You do not own territory `{territory_id}`."));
    }
    let Some(removed) = state.buildings.remove(territory_id) else {
        return Err(format!("`{territory_id}` has no building to demolish."));
    };
    let refund = removed.kind.demolish_refund();
    let econ = state.economy_mut(nation_id);
    econ.funds = econ.funds.saturating_add(refund);
    Ok((removed.kind, refund))
}

/// Repairs every damaged building owned by `nation_id` in one action.
pub fn repair_all_buildings(
    state: &mut CampaignState,
    nation_id: &str,
    claims: &[LegacyClaim],
) -> Result<(usize, u32), String> {
    let owned: BTreeSet<&str> = claims
        .iter()
        .filter(|c| c.identifier.id == nation_id)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();
    let targets: Vec<String> = state
        .buildings
        .iter()
        .filter(|(tid, b)| b.damaged && owned.contains(tid.as_str()))
        .map(|(tid, _)| tid.clone())
        .collect();
    if targets.is_empty() {
        return Err("You have no damaged buildings to repair.".to_owned());
    }
    let total_cost: u32 = targets
        .iter()
        .filter_map(|tid| state.buildings.get(tid))
        .map(|b| b.kind.repair_cost())
        .sum();
    let funds = state.economy_mut(nation_id).funds;
    if funds < total_cost {
        return Err(format!(
            "Need {total_cost} funds to repair {} building(s) (you have {funds}).",
            targets.len()
        ));
    }
    state.economy_mut(nation_id).funds -= total_cost;
    for tid in &targets {
        if let Some(b) = state.buildings.get_mut(tid) {
            b.damaged = false;
        }
    }
    Ok((targets.len(), total_cost))
}

/// Upgrades a multi-level building (currently `ResearchCenter` Lv1 -> Lv2 -> Lv3 Nuclear Silo).
pub fn upgrade_building(
    state: &mut CampaignState,
    nation_id: &str,
    territory_id: &str,
    claims: &[LegacyClaim],
) -> Result<(BuildingKind, u8, u32), String> {
    let owns = claims
        .iter()
        .any(|c| c.identifier.id == nation_id && c.territory.identity.raw_value == territory_id);
    if !owns {
        return Err(format!("You do not own territory `{territory_id}`."));
    }
    let Some(cur) = state.buildings.get(territory_id).cloned() else {
        return Err(format!("`{territory_id}` has no building to upgrade."));
    };
    if cur.damaged {
        return Err(format!(
            "Repair the {} at `{territory_id}` before upgrading it.",
            cur.kind.as_str()
        ));
    }
    let Some(cost) = cur.kind.upgrade_cost(cur.level) else {
        return Err(format!(
            "{} at `{territory_id}` cannot be upgraded further.",
            cur.kind.display_with_level(cur.level)
        ));
    };
    let funds = state.economy_mut(nation_id).funds;
    if funds < cost {
        return Err(format!("Need {cost} funds to upgrade (you have {funds})."));
    }
    let next_level = cur.level.max(1) + 1;
    state.economy_mut(nation_id).funds -= cost;
    if let Some(b) = state.buildings.get_mut(territory_id) {
        b.level = next_level;
    }
    Ok((cur.kind, next_level, cost))
}

/// Returns effective building construction funds cost after tech discounts.
pub fn effective_building_cost(state: &CampaignState, nation_id: &str, kind: BuildingKind) -> u32 {
    let tech = state.tech_of(nation_id);
    let base = kind.funds_cost();
    let discount = match kind {
        BuildingKind::CommandPost | BuildingKind::AmmoCamp if tech.military >= 1 => 2,
        BuildingKind::Factory | BuildingKind::RepairDepot if tech.industry >= 2 => 2,
        BuildingKind::Fort | BuildingKind::AntiAir if tech.defense >= 1 => 2,
        _ => 0,
    };
    base.saturating_sub(discount).max(2)
}

/// Returns effective rail funds cost after Industry Lv2 discount.
pub fn effective_rail_cost(state: &CampaignState, nation_id: &str) -> u32 {
    if state.tech_of(nation_id).industry >= 2 {
        RAIL_FUNDS_COST.saturating_sub(2)
    } else {
        RAIL_FUNDS_COST
    }
}

/// Returns effective `/strike` funds cost after Military Lv1 discount.
pub fn effective_strike_cost(state: &CampaignState, nation_id: &str) -> u32 {
    if state.tech_of(nation_id).military >= 1 {
        BOMBER_FUNDS_COST.saturating_sub(2)
    } else {
        BOMBER_FUNDS_COST
    }
}

/// Returns effective `/nuke` funds cost after Military Lv2 discount.
pub fn effective_nuke_cost(state: &CampaignState, nation_id: &str, tier: NukeTier) -> u32 {
    let base = tier.funds_cost();
    if state.tech_of(nation_id).military >= 2 {
        base.saturating_sub(4)
    } else {
        base
    }
}

/// Unlocks the next level (`1..=3`) of `branch`, requiring an undamaged `ResearchCenter` of at
/// least that level.
pub fn research_tech(
    state: &mut CampaignState,
    nation_id: &str,
    branch: TechBranch,
    claims: &[LegacyClaim],
) -> Result<(TechBranch, u8, u32), String> {
    let owned: BTreeSet<&str> = claims
        .iter()
        .filter(|c| c.identifier.id == nation_id)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();
    let max_rc_level = state
        .buildings
        .iter()
        .filter(|(tid, b)| {
            !b.damaged && b.kind == BuildingKind::ResearchCenter && owned.contains(tid.as_str())
        })
        .map(|(_, b)| b.level.max(1))
        .max()
        .unwrap_or(0);
    if max_rc_level == 0 {
        return Err(
            "Build an undamaged Research Center first to research technologies.".to_owned(),
        );
    }

    let cur = state.tech_of(nation_id).level(branch);
    let next = cur + 1;
    let Some(cost) = TechBranch::cost_for_level(next) else {
        return Err(format!(
            "{} tech is already at max level (Lv3).",
            branch.as_str()
        ));
    };
    if max_rc_level < next {
        return Err(format!(
            "{} Lv{next} requires an undamaged Research Center Lv{next}+ (you have Lv{max_rc_level}).",
            branch.as_str()
        ));
    }
    let funds = state.economy_mut(nation_id).funds;
    if funds < cost {
        return Err(format!(
            "Need {cost} funds to research {} Lv{next} (you have {funds}).",
            branch.as_str()
        ));
    }
    let econ = state.economy_mut(nation_id);
    econ.funds -= cost;
    econ.tech.set_level(branch, next);
    Ok((branch, next, cost))
}

/// Nuclear weapon delivery tier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum NukeTier {
    Bomber,
    Missile,
    StealthMissile,
}

impl NukeTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bomber => "Nuclear Bomber",
            Self::Missile => "Nuclear Missile",
            Self::StealthMissile => "Stealth Missile",
        }
    }

    pub fn funds_cost(self) -> u32 {
        match self {
            Self::Bomber => NUKE_BOMBER_FUNDS_COST,
            Self::Missile => NUKE_MISSILE_FUNDS_COST,
            Self::StealthMissile => NUKE_STEALTH_FUNDS_COST,
        }
    }

    pub fn manpower_cost(self) -> u32 {
        match self {
            Self::Bomber => NUKE_BOMBER_MANPOWER_COST,
            Self::Missile => NUKE_MISSILE_MANPOWER_COST,
            Self::StealthMissile => NUKE_STEALTH_MANPOWER_COST,
        }
    }

    pub fn ammo_cost(self) -> u32 {
        match self {
            Self::Bomber => NUKE_BOMBER_AMMO_COST,
            Self::Missile => NUKE_MISSILE_AMMO_COST,
            Self::StealthMissile => NUKE_STEALTH_AMMO_COST,
        }
    }
}

/// Result of launching a nuclear strike against an enemy territory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum NukeOutcome {
    Intercepted,
    Detonated {
        target: String,
        affected: Vec<String>,
        effects: Vec<String>,
        claim_penalty: u8,
    },
}

/// Checks whether `defender_nation_id` has AA/Silo air-defense coverage over `target_tid`.
fn has_air_defense(
    defender_nation_id: &str,
    target_tid: &str,
    claims: &[LegacyClaim],
    state: &CampaignState,
    adjacency: &AdjacencyTable,
) -> bool {
    let is_shield = |tid: &str| {
        state.buildings.get(tid).is_some_and(|b| {
            !b.damaged
                && (b.kind == BuildingKind::AntiAir
                    || (b.kind == BuildingKind::ResearchCenter && b.level >= 3))
        })
    };
    if is_shield(target_tid) {
        return true;
    }
    if let Some(neighbors) = adjacency.neighbors(target_tid) {
        for nb in neighbors {
            let is_def_tile = claims.iter().any(|c| {
                c.territory.identity.raw_value == *nb && c.identifier.id == defender_nation_id
            });
            if is_def_tile && is_shield(nb) {
                return true;
            }
        }
    }
    false
}

/// Executes a Tier 1 (`Bomber`) or Tier 2 (`Missile`) nuclear strike.
#[allow(clippy::too_many_arguments)]
pub fn execute_nuclear_strike(
    attacker_nation_id: &str,
    defender_nation_id: &str,
    target_tid: &str,
    tier: NukeTier,
    claims: &[LegacyClaim],
    state: &mut CampaignState,
    adjacency: &AdjacencyTable,
    rng: &mut impl Rng,
) -> Result<NukeOutcome, String> {
    if attacker_nation_id == defender_nation_id {
        return Err("You cannot nuke your own territory.".to_owned());
    }
    let owner_ok = claims.iter().any(|c| {
        c.territory.identity.raw_value == target_tid && c.identifier.id == defender_nation_id
    });
    if !owner_ok {
        return Err("Target territory is not owned by an enemy.".to_owned());
    }

    let attacker_owned: BTreeSet<&str> = claims
        .iter()
        .filter(|c| c.identifier.id == attacker_nation_id)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();
    let has_prereq = match tier {
        NukeTier::Bomber => state.buildings.iter().any(|(tid, b)| {
            !b.damaged
                && attacker_owned.contains(tid.as_str())
                && ((b.kind == BuildingKind::ResearchCenter && b.level >= 2)
                    || b.kind == BuildingKind::Airport)
        }),
        NukeTier::Missile => state.buildings.iter().any(|(tid, b)| {
            !b.damaged
                && attacker_owned.contains(tid.as_str())
                && b.kind == BuildingKind::ResearchCenter
                && b.level >= 3
        }),
        NukeTier::StealthMissile => {
            state.tech_of(attacker_nation_id).military >= 3
                && state.buildings.iter().any(|(tid, b)| {
                    !b.damaged
                        && attacker_owned.contains(tid.as_str())
                        && b.kind == BuildingKind::ResearchCenter
                        && b.level >= 3
                })
        }
    };
    if !has_prereq {
        return Err(match tier {
            NukeTier::Bomber => {
                "Nuclear Bomber requires an undamaged Research Center (Lv2+) or Airport.".to_owned()
            }
            NukeTier::Missile => {
                "Nuclear Missile requires an undamaged Nuclear Silo (Research Center Lv3)."
                    .to_owned()
            }
            NukeTier::StealthMissile => {
                "Stealth Missile requires Military Lv3 and an undamaged Nuclear Silo (Research Center Lv3)."
                    .to_owned()
            }
        });
    }

    let f_cost = effective_nuke_cost(state, attacker_nation_id, tier);
    let m_cost = tier.manpower_cost();
    let a_cost = tier.ammo_cost();
    let def_tech = state.tech_of(defender_nation_id);
    let econ = state.economy_mut(attacker_nation_id);
    if econ.funds < f_cost {
        return Err(format!(
            "Not enough funds (need {f_cost}, have {}).",
            econ.funds
        ));
    }
    if econ.manpower < m_cost {
        return Err(format!(
            "Not enough manpower (need {m_cost}, have {}).",
            econ.manpower
        ));
    }
    if econ.ammo < a_cost {
        return Err(format!(
            "Not enough ammo (need {a_cost}, have {}).",
            econ.ammo
        ));
    }
    econ.funds -= f_cost;
    econ.manpower -= m_cost;
    econ.ammo -= a_cost;

    let aa_shielded = has_air_defense(defender_nation_id, target_tid, claims, state, adjacency);
    let bomber_aa_hit = if def_tech.defense >= 2 { 20u32 } else { 35u32 };
    let hit_chance = match (tier, aa_shielded) {
        (NukeTier::Bomber, true) => bomber_aa_hit,
        (NukeTier::Bomber, false) => 80u32,
        (NukeTier::Missile, true) => 85u32,
        (NukeTier::Missile, false) => 100u32,
        // Stealth Missile bypasses all detectors/AA.
        (NukeTier::StealthMissile, _) => 100u32,
    };
    if hit_chance < 100 && rng.gen_range(0..100u32) >= hit_chance {
        return Ok(NukeOutcome::Intercepted);
    }

    // Collect blast zone tiles deterministically (target + adjacent defender tiles).
    let mut splash: Vec<String> = adjacency
        .neighbors(target_tid)
        .into_iter()
        .flatten()
        .filter(|nb| {
            claims.iter().any(|c| {
                c.territory.identity.raw_value == **nb && c.identifier.id == defender_nation_id
            })
        })
        .cloned()
        .collect();
    splash.sort();
    if tier == NukeTier::Bomber {
        splash.truncate(2);
    }
    let mut affected = vec![target_tid.to_owned()];
    affected.extend(splash);

    let mut effects = Vec::new();
    let mut hit_research_lab = false;
    for (idx, tid) in affected.iter().enumerate() {
        let mut tile_notes = Vec::new();
        if let Some(b) = state.buildings.get_mut(tid) {
            let mut changed = false;
            if !b.damaged {
                b.damaged = true;
                changed = true;
            }
            if b.kind == BuildingKind::ResearchCenter {
                hit_research_lab = true;
                if idx == 0 && b.level > 1 {
                    b.level -= 1;
                    changed = true;
                }
            }
            if changed {
                tile_notes.push(format!("{} hit", b.kind.display_with_level(b.level)));
            }
        }
        if let Some(s) = state.settlements.get_mut(tid) {
            let prev = s.tier;
            s.tier = s.tier.degrade();
            s.turns_held = 0;
            if s.tier != prev {
                tile_notes.push(format!("{} -> {}", prev.as_str(), s.tier.as_str()));
            }
        }
        if !tile_notes.is_empty() {
            effects.push(format!("`{tid}` ({})", tile_notes.join(", ")));
        }
    }

    // When a missile strikes a Research Center, part of the target's tech progress is lost.
    if hit_research_lab && matches!(tier, NukeTier::Missile | NukeTier::StealthMissile) {
        if let Some((lost_branch, new_lv)) = degrade_highest_tech(state, defender_nation_id) {
            effects.push(format!(
                "research lost ({} -> Lv{new_lv})",
                lost_branch.as_str()
            ));
        }
    }

    let penalty = match tier {
        NukeTier::Bomber => 1u8,
        NukeTier::Missile | NukeTier::StealthMissile => 2u8,
    };
    let def_econ = state.economy_mut(defender_nation_id);
    def_econ.bombing_penalty_turns = def_econ
        .bombing_penalty_turns
        .saturating_add(penalty)
        .min(3);

    Ok(NukeOutcome::Detonated {
        target: target_tid.to_owned(),
        affected,
        effects,
        claim_penalty: penalty,
    })
}

/// Drops 1 level from the nation's highest unlocked technology branch (returns `None` if all Lv0).
pub fn degrade_highest_tech(
    state: &mut CampaignState,
    nation_id: &str,
) -> Option<(TechBranch, u8)> {
    let tech = state.tech_of(nation_id);
    let best = [
        (TechBranch::Military, tech.military),
        (TechBranch::Industry, tech.industry),
        (TechBranch::Defense, tech.defense),
    ]
    .into_iter()
    .max_by_key(|(_, lv)| *lv)?;
    if best.1 == 0 {
        return None;
    }
    let new_lv = best.1 - 1;
    state.economy_mut(nation_id).tech.set_level(best.0, new_lv);
    Some((best.0, new_lv))
}

/// Returns the attacker's highest undamaged `SpyCenter` level (`0` if none).
pub fn max_spy_center_level(state: &CampaignState, nation_id: &str, claims: &[LegacyClaim]) -> u8 {
    let owned: BTreeSet<&str> = claims
        .iter()
        .filter(|c| c.identifier.id == nation_id)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();
    state
        .buildings
        .iter()
        .filter(|(tid, b)| {
            !b.damaged && b.kind == BuildingKind::SpyCenter && owned.contains(tid.as_str())
        })
        .map(|(_, b)| b.level.max(1))
        .max()
        .unwrap_or(0)
}

/// Espionage operation type (all results remain private/ephemeral on success).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SpyAction {
    Intel,
    SabotageTile,
    SabotageResearch,
    CounterIntel,
}

/// Outcome of executing a covert espionage operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum SpyOutcome {
    IntelSuccess,
    SabotageTileSuccess { target: String, note: String },
    SabotageResearchSuccess { branch: TechBranch, new_level: u8 },
    CounterIntelActive { turns: u8 },
    Caught { exposed: bool },
}

/// Executes a covert spy operation enforcing `SpyCenter` level, per-turn limit (`1/2/3`),
/// funds/manpower costs, stealth vs counter-intel odds, and silent success.
#[allow(clippy::too_many_arguments)]
pub fn execute_spy_op(
    attacker_nation_id: &str,
    defender_nation_id: &str,
    action: SpyAction,
    target_tid: Option<&str>,
    claims: &[LegacyClaim],
    state: &mut CampaignState,
    rng: &mut impl Rng,
) -> Result<SpyOutcome, String> {
    let spy_lv = max_spy_center_level(state, attacker_nation_id, claims);
    if spy_lv == 0 {
        return Err("Build an undamaged Spy Center first to deploy spies.".to_owned());
    }
    if action != SpyAction::CounterIntel && attacker_nation_id == defender_nation_id {
        return Err("You cannot send a spy against yourself.".to_owned());
    }

    let ops_limit = spy_lv.min(3);
    let ops_used = state.economy_mut(attacker_nation_id).spy_ops_used;
    if ops_used >= ops_limit {
        return Err(format!(
            "Spy operation limit reached for this turn ({ops_used}/{ops_limit}). Upgrade your Spy Center for more ops."
        ));
    }

    if action == SpyAction::SabotageResearch && spy_lv < 2 {
        return Err(
            "Sabotage Research requires an undamaged Spy Center Lv2+ (Stealth Spies).".to_owned(),
        );
    }

    if action == SpyAction::SabotageTile {
        let Some(tid) = target_tid else {
            return Err("Provide `territory` for Sabotage Tile.".to_owned());
        };
        let owned_by_def = claims.iter().any(|c| {
            c.territory.identity.raw_value == tid && c.identifier.id == defender_nation_id
        });
        if !owned_by_def {
            return Err(format!("Territory `{tid}` is not owned by an enemy."));
        }
    }

    let (f_cost, m_cost) = match action {
        SpyAction::Intel => (SPY_INTEL_FUNDS_COST, SPY_INTEL_MANPOWER_COST),
        SpyAction::SabotageTile => (
            SPY_SABOTAGE_TILE_FUNDS_COST,
            SPY_SABOTAGE_TILE_MANPOWER_COST,
        ),
        SpyAction::SabotageResearch => (
            SPY_SABOTAGE_RESEARCH_FUNDS_COST,
            SPY_SABOTAGE_RESEARCH_MANPOWER_COST,
        ),
        SpyAction::CounterIntel => (
            SPY_COUNTER_INTEL_FUNDS_COST,
            SPY_COUNTER_INTEL_MANPOWER_COST,
        ),
    };
    let econ = state.economy_mut(attacker_nation_id);
    if econ.funds < f_cost {
        return Err(format!(
            "Not enough funds (need {f_cost}, have {}).",
            econ.funds
        ));
    }
    if econ.manpower < m_cost {
        return Err(format!(
            "Not enough manpower (need {m_cost}, have {}).",
            econ.manpower
        ));
    }
    econ.funds -= f_cost;
    econ.manpower -= m_cost;
    econ.spy_ops_used = econ.spy_ops_used.saturating_add(1);

    if action == SpyAction::CounterIntel {
        let econ = state.economy_mut(attacker_nation_id);
        econ.counter_intel_turns = econ.counter_intel_turns.max(3);
        return Ok(SpyOutcome::CounterIntelActive {
            turns: econ.counter_intel_turns,
        });
    }

    let def_ci = state
        .economy
        .get(defender_nation_id)
        .is_some_and(|e| e.counter_intel_turns > 0);
    let base_chance: u32 = match (action, spy_lv) {
        (SpyAction::Intel, 1) => 75,
        (SpyAction::Intel, 2) => 90,
        (SpyAction::Intel, _) => 96,
        (SpyAction::SabotageTile, 1) => 55,
        (SpyAction::SabotageTile, 2) => 72,
        (SpyAction::SabotageTile, _) => 85,
        (SpyAction::SabotageResearch, 2) => 45,
        (SpyAction::SabotageResearch, _) => 60,
        _ => 0,
    };
    let success_chance = if def_ci {
        base_chance.saturating_sub(20)
    } else {
        base_chance
    };

    if rng.gen_range(0..100u32) >= success_chance {
        // Caught! Stealth spies (Lv2+) are far less likely to expose the sender.
        let expose_chance = match (spy_lv, def_ci) {
            (1, true) => 80u32,
            (1, false) => 55u32,
            (2, true) => 40u32,
            (2, false) => 20u32,
            (_, true) => 25u32,
            (_, false) => 10u32,
        };
        let exposed = rng.gen_range(0..100u32) < expose_chance;
        return Ok(SpyOutcome::Caught { exposed });
    }

    match action {
        SpyAction::Intel => Ok(SpyOutcome::IntelSuccess),
        SpyAction::SabotageTile => {
            let tid = target_tid.unwrap_or("");
            let note = if let Some(b) = state.buildings.get_mut(tid) {
                if !b.damaged {
                    b.damaged = true;
                    format!("{} disabled (damaged)", b.kind.display_with_level(b.level))
                } else {
                    let def_econ = state.economy_mut(defender_nation_id);
                    def_econ.ammo = def_econ.ammo.saturating_sub(3);
                    "ammo depot raided (-3 ammo)".to_owned()
                }
            } else {
                let def_econ = state.economy_mut(defender_nation_id);
                def_econ.ammo = def_econ.ammo.saturating_sub(3);
                "supply stocks sabotaged (-3 ammo)".to_owned()
            };
            Ok(SpyOutcome::SabotageTileSuccess {
                target: tid.to_owned(),
                note,
            })
        }
        SpyAction::SabotageResearch => {
            if let Some((branch, new_level)) = degrade_highest_tech(state, defender_nation_id) {
                Ok(SpyOutcome::SabotageResearchSuccess { branch, new_level })
            } else {
                let def_econ = state.economy_mut(defender_nation_id);
                def_econ.funds = def_econ.funds.saturating_sub(4);
                Ok(SpyOutcome::SabotageTileSuccess {
                    target: "Treasury".to_owned(),
                    note: "no active tech to sabotage; siphoned 4 funds".to_owned(),
                })
            }
        }
        SpyAction::CounterIntel => unreachable!(),
    }
}

/// Result of launching a bombing strike against an enemy territory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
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

    let f_cost = effective_strike_cost(state, attacker_nation_id);
    let def_tech = state.tech_of(defender_nation_id);
    let econ = state.economy_mut(attacker_nation_id);
    if econ.funds < f_cost {
        return Err(format!(
            "Not enough funds (need {f_cost}, have {}).",
            econ.funds
        ));
    }
    if econ.manpower < BOMBER_MANPOWER_COST {
        return Err(format!(
            "Not enough manpower (need {BOMBER_MANPOWER_COST}, have {}).",
            econ.manpower
        ));
    }
    if econ.ammo < STRIKE_AMMO_COST {
        return Err(format!(
            "Not enough ammo (need {STRIKE_AMMO_COST}, have {}).",
            econ.ammo
        ));
    }
    econ.funds -= f_cost;
    econ.manpower -= BOMBER_MANPOWER_COST;
    econ.ammo -= STRIKE_AMMO_COST;

    // Check AA or Lv3 Silo shield on target or any adjacent defender tile.
    let aa_shielded = has_air_defense(defender_nation_id, target_tid, claims, state, adjacency);

    let hit_chance = if aa_shielded {
        if def_tech.defense >= 2 {
            20u32
        } else {
            35u32
        }
    } else {
        80u32
    };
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
        self.resolve(
            attacker_id,
            defender_id,
            territory_id,
            adjacency,
            claims,
            constants,
            rng,
            None,
        )
    }

    fn success_with_dice(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        constants: GameConstants,
        rng: &mut impl Rng,
        dice: &mut Option<CombatDice>,
    ) -> bool {
        self.resolve(
            attacker_id,
            defender_id,
            territory_id,
            adjacency,
            claims,
            constants,
            rng,
            Some(dice),
        )
    }
}

impl CampaignAttack<'_> {
    #[allow(clippy::too_many_arguments)]
    fn resolve(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        constants: GameConstants,
        rng: &mut impl Rng,
        dice: Option<&mut Option<CombatDice>>,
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
        let mut has_command_post = false;

        for neighbor in neighbors {
            if let Some(&(owner, ttype)) = claim_by_territory.get(neighbor.as_str()) {
                if owner == attacker_id {
                    if !self.unsupplied.contains(neighbor) {
                        has_supplied_attacker = true;
                    }
                    if self
                        .state
                        .buildings
                        .get(neighbor)
                        .is_some_and(|b| !b.damaged && b.kind == BuildingKind::CommandPost)
                    {
                        has_command_post = true;
                    } else if let Some(n2s) = adjacency.neighbors(neighbor) {
                        for n2 in n2s {
                            if claim_by_territory
                                .get(n2.as_str())
                                .is_some_and(|&(o, _)| o == attacker_id)
                                && self.state.buildings.get(n2).is_some_and(|b| {
                                    !b.damaged && b.kind == BuildingKind::CommandPost
                                })
                            {
                                has_command_post = true;
                                break;
                            }
                        }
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

        // Capped manpower advantage (+1 attack side if >= 1.5x defender manpower), Command Post,
        // and Military Lv3 raising the attack side cap from d9 -> d10.
        let atk_econ = self.state.economy.get(attacker_id);
        let atk_mp = atk_econ.map(|e| e.manpower).unwrap_or(10);
        let atk_ammo = atk_econ.map(|e| e.ammo).unwrap_or(STARTING_AMMO);
        let atk_cap = if self.state.tech_of(attacker_id).military >= 3 {
            MAX_ATTACK_SIDES + 1
        } else {
            MAX_ATTACK_SIDES
        };
        let def_mp = self
            .state
            .economy
            .get(defender_id)
            .map(|e| e.manpower)
            .unwrap_or(10);
        if atk_mp * 2 >= def_mp * 3 && atk_mp > def_mp {
            attack_sides = attack_sides.saturating_add(1).min(atk_cap);
        }
        if has_command_post {
            attack_sides = attack_sides.saturating_add(1).min(atk_cap);
        }

        // Low ammo never soft-locks turns: gentle -1 attack side penalty (floor d6).
        if atk_ammo == 0 {
            attack_sides = attack_sides.saturating_sub(1).max(6);
        }

        // Unsupplied combat penalties.
        if !has_supplied_attacker {
            attack_sides = attack_sides.saturating_sub(2).max(6);
        }
        if self.unsupplied.contains(territory_id) {
            defense_sides = defense_sides.saturating_sub(1).max(4);
        }

        roll_combat(
            Dice {
                sides: attack_sides,
                amount: attack_rolls,
            },
            Dice {
                sides: defense_sides,
                amount: defense_rolls,
            },
            rng,
            dice,
        )
    }
}
