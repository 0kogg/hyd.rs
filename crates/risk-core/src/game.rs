use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use rand::seq::SliceRandom;
use rand::Rng;
use risk_map::AdjacencyTable;
use thiserror::Error;
use uuid::Uuid;

use crate::campaign::CampaignState;
use crate::legacy::{
    Feature, GameConstants, GameMode, GamePhase, LegacyAlliance, LegacyClaim,
    LegacyClaimedTerritory, LegacyColor, LegacyFeatureFlag, LegacyInstant, LegacyNation,
    LegacyPalette, LegacyPlayer, LegacySave, LegacyTerritoryIdentity, StringId, TerritoryType,
};

#[derive(Debug, Error)]
pub enum GameError {
    #[error("{0}")]
    InvalidState(String),
    #[error("unsupported game mode: {0}")]
    UnsupportedMode(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimOverride {
    None,
    Auto,
    Exact,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllianceStatus {
    None,
    Outgoing,
    Incoming,
    Complete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    None,
    NoPlayers,
    Defeat,
    AlliedVictory,
    Stalemate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnOrder {
    Standard,
    Random,
    ReverseStandard,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimEvent {
    pub attacker: LegacyNation,
    pub leader: LegacyPlayer,
    pub free_claims: Vec<LegacyClaim>,
    pub won_claims: Vec<LegacyClaim>,
    pub defended_claims: Vec<LegacyClaim>,
    /// Concentrated attack stacks `(territory_id, attempts_used_of_total, captured)` for any
    /// enemy territory targeted more than once in the same claim command.
    pub stacked_attempts: Vec<(String, usize, usize, bool)>,
    pub steps: Vec<ClaimStep>,
}

/// Ordered ownership effects of one resolved claim within a submitted plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ClaimStep {
    pub territory: String,
    pub outcome: &'static str,
    pub relocated_capital: Option<String>,
    pub dice: Option<CombatDice>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CombatDice {
    pub attack: Vec<u32>,
    pub defense: Vec<u32>,
    pub attack_sides: u32,
    pub defense_sides: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateEvent {
    pub current: Option<LegacyPlayer>,
    pub previous: Option<LegacyPlayer>,
    pub defeated: Vec<LegacyPlayer>,
    pub end_reason: EndReason,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct BlitzPocketEvent {
    pub from_nation_id: String,
    pub to_nation_id: Option<String>,
    pub tiles: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllianceEvent {
    pub ally_nation: LegacyNation,
    pub ally_leader: LegacyPlayer,
    pub coally_nation: LegacyNation,
    pub coally_leader: LegacyPlayer,
    pub status: AllianceStatus,
    pub end_reason: EndReason,
}

/// Dice matching `com.riskrieg.bot.game.Dice`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Dice {
    pub sides: u32,
    pub amount: u32,
}

impl Dice {
    pub fn roll_max(self, rng: &mut impl Rng) -> u32 {
        let mut max = 0;
        for _ in 0..self.amount {
            let roll = rng.gen_range(1..=self.sides);
            if roll > max {
                max = roll;
            }
        }
        max
    }
}

/// Resolve combat and optionally retain each die without changing the RNG stream.
pub(crate) fn roll_combat(
    attack: Dice,
    defense: Dice,
    rng: &mut impl Rng,
    trace: Option<&mut Option<CombatDice>>,
) -> bool {
    let Some(trace) = trace else {
        return attack.roll_max(rng) > defense.roll_max(rng);
    };
    let attack_rolls: Vec<_> = (0..attack.amount)
        .map(|_| rng.gen_range(1..=attack.sides))
        .collect();
    let defense_rolls: Vec<_> = (0..defense.amount)
        .map(|_| rng.gen_range(1..=defense.sides))
        .collect();
    let won = attack_rolls.iter().max() > defense_rolls.iter().max();
    *trace = Some(CombatDice {
        attack: attack_rolls,
        defense: defense_rolls,
        attack_sides: attack.sides,
        defense_sides: defense.sides,
    });
    won
}

#[derive(Clone, Debug)]
pub struct GiveEvent {
    pub from_leader: LegacyPlayer,
    pub to_leader: LegacyPlayer,
    pub transferred: Vec<String>,
}

/// Combat resolver trait (mirrors `com.riskrieg.core.api.game.Attack`).
pub trait AttackResolver {
    #[allow(clippy::too_many_arguments)]
    fn success(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        constants: GameConstants,
        rng: &mut impl Rng,
    ) -> bool;

    #[allow(clippy::too_many_arguments)]
    fn success_with_dice(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        constants: GameConstants,
        rng: &mut impl Rng,
        _dice: &mut Option<CombatDice>,
    ) -> bool {
        self.success(
            attacker_id,
            defender_id,
            territory_id,
            adjacency,
            claims,
            constants,
            rng,
        )
    }
}

/// Standard attack rules matching `com.riskrieg.bot.game.StandardAttack`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardAttack;

impl AttackResolver for StandardAttack {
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

impl StandardAttack {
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
        let target_claim = claims
            .iter()
            .find(|c| c.territory.identity.raw_value == territory_id);
        let Some(target) = target_claim else {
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
        let attack_sides: u32 = 8;
        let mut defense_sides: u32 = 6;

        for neighbor in neighbors {
            if let Some(&(owner, ttype)) = claim_by_territory.get(neighbor.as_str()) {
                if owner == attacker_id {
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

/// Blitzkrieg attack resolver: every valid enemy attack captures immediately.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlitzAttack;

impl AttackResolver for BlitzAttack {
    fn success(
        &self,
        attacker_id: &str,
        defender_id: &str,
        territory_id: &str,
        _adjacency: &AdjacencyTable,
        claims: &[LegacyClaim],
        _constants: GameConstants,
        _rng: &mut impl Rng,
    ) -> bool {
        attacker_id != defender_id
            && claims.iter().any(|c| {
                c.identifier.id == defender_id && c.territory.identity.raw_value == territory_id
            })
    }
}

/// Core Discord-independent Riskrieg game state machine supporting Conquest, Regicide, Brawl, and Blitzkrieg.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub identifier: StringId,
    pub mode: GameMode,
    pub constants: GameConstants,
    pub palette: LegacyPalette,
    pub creation_time: LegacyInstant,
    pub updated_time: LegacyInstant,
    pub phase: GamePhase,
    pub map_codename: String,
    pub players: VecDeque<LegacyPlayer>,
    pub nations: Vec<LegacyNation>,
    pub claims: Vec<LegacyClaim>,
    pub alliances: Vec<LegacyAlliance>,
    pub feature_flags: Vec<LegacyFeatureFlag>,
    pub campaign: CampaignState,
    extra: BTreeMap<String, serde_json::Value>,
}

impl Game {
    pub fn new(
        identifier: impl Into<String>,
        mode: GameMode,
        constants: GameConstants,
        palette: LegacyPalette,
        feature_flags: Vec<LegacyFeatureFlag>,
    ) -> Result<Self, GameError> {
        if palette.sorted_color_set.len() != constants.maximum_players as usize {
            return Err(GameError::InvalidState(
                "The maximum number of players must equal the amount of colors provided".to_owned(),
            ));
        }
        let now = LegacyInstant::now();
        Ok(Self {
            identifier: StringId::new(identifier),
            mode,
            constants,
            palette,
            creation_time: now,
            updated_time: now,
            phase: GamePhase::Setup,
            map_codename: String::new(),
            players: VecDeque::new(),
            nations: Vec::new(),
            claims: Vec::new(),
            alliances: Vec::new(),
            feature_flags,
            campaign: CampaignState::default(),
            extra: BTreeMap::new(),
        })
    }

    pub fn from_legacy_save(save: LegacySave) -> Result<Self, GameError> {
        let mode = GameMode::from_type_name(&save.mode_type)
            .ok_or_else(|| GameError::UnsupportedMode(save.mode_type.clone()))?;
        if save.palette.sorted_color_set.len() != save.constants.maximum_players as usize {
            return Err(GameError::InvalidState(
                "The maximum number of players must equal the amount of colors provided".to_owned(),
            ));
        }
        let mut extra = save.extra;
        let campaign: CampaignState = extra
            .remove("campaign")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        Ok(Self {
            identifier: save.identifier,
            mode,
            constants: save.constants,
            palette: save.palette,
            creation_time: save.creation_time,
            updated_time: save.updated_time,
            phase: save.phase,
            map_codename: save.map_codename,
            players: VecDeque::from(save.players),
            nations: save.nations,
            claims: save.claims,
            alliances: save.alliances,
            feature_flags: save.feature_flags,
            campaign,
            extra,
        })
    }

    pub fn to_legacy_save(&self) -> LegacySave {
        let mut extra = self.extra.clone();
        if !self.campaign.is_empty() {
            if let Ok(val) = serde_json::to_value(&self.campaign) {
                extra.insert("campaign".to_owned(), val);
            }
        }
        LegacySave {
            identifier: self.identifier.clone(),
            constants: self.constants,
            palette: self.palette.clone(),
            creation_time: self.creation_time,
            updated_time: self.updated_time,
            phase: self.phase,
            map_codename: self.map_codename.clone(),
            players: self.players.iter().cloned().collect(),
            nations: self.nations.clone(),
            claims: self.claims.clone(),
            alliances: self.alliances.clone(),
            feature_flags: self.feature_flags.clone(),
            mode_type: self.mode.type_name().to_owned(),
            extra,
        }
    }

    /// Records a player's Discord `@username` in `extra["handles"]` (used for `Nickname (@username)`).
    pub fn set_player_handle(&mut self, player_id: &str, handle: &str) {
        let trimmed = handle.trim();
        if trimmed.is_empty() {
            return;
        }
        let map = self
            .extra
            .entry("handles".to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let serde_json::Value::Object(obj) = map {
            obj.insert(
                player_id.to_owned(),
                serde_json::Value::String(trimmed.to_owned()),
            );
        }
    }

    /// Returns a player's recorded Discord `@username` if stored.
    pub fn player_handle(&self, player_id: &str) -> Option<&str> {
        self.extra
            .get("handles")
            .and_then(|v| v.as_object())
            .and_then(|obj| obj.get(player_id))
            .and_then(|v| v.as_str())
    }

    /// Full end-of-turn `Campaign` tick (supply collapse, income, settlement growth, events).
    pub fn tick_nation_campaign_turn(
        &mut self,
        nation_id: &str,
        adjacency: &AdjacencyTable,
        rng: &mut impl Rng,
    ) -> crate::campaign::CampaignTurnReport {
        if !self.is_feature_enabled(Feature::Campaign) || self.phase != GamePhase::Active {
            return crate::campaign::CampaignTurnReport::default();
        }
        crate::campaign::tick_nation_campaign_turn(
            nation_id,
            &mut self.claims,
            &mut self.campaign,
            adjacency,
            rng,
        )
    }

    /// Ticks supply-line collapse counters for `nation_id` when `Feature::Campaign` is enabled.
    pub fn tick_nation_supply(
        &mut self,
        nation_id: &str,
        adjacency: &AdjacencyTable,
    ) -> Vec<String> {
        if !self.is_feature_enabled(Feature::Campaign) || self.phase != GamePhase::Active {
            return Vec::new();
        }
        crate::campaign::tick_nation_supply(
            nation_id,
            &mut self.claims,
            &mut self.campaign,
            adjacency,
        )
    }

    /// Resolves Blitzkrieg 1-turn pocket annexation for `nation_id`.
    /// Each disconnected connected component is immediately annexed by the neighboring enemy
    /// nation with strictly the most unique bordering tiles; ties or isolated pockets turn neutral.
    /// Respects Campaign `Airport` supply hubs and `rails` when `Feature::Campaign` is enabled.
    pub fn resolve_blitzkrieg_pockets(
        &mut self,
        nation_id: &str,
        adjacency: &AdjacencyTable,
    ) -> Vec<BlitzPocketEvent> {
        if self.mode != GameMode::Blitzkrieg || self.phase != GamePhase::Active {
            return Vec::new();
        }
        let campaign_enabled = self.is_feature_enabled(Feature::Campaign);
        let status = crate::campaign::compute_supply_status_with_campaign(
            nation_id,
            &self.claims,
            adjacency,
            campaign_enabled.then_some(&self.campaign),
        );
        if status.unsupplied.is_empty() {
            return Vec::new();
        }

        // Group unsupplied territories into connected components (using adjacency and rails).
        let mut rail_links: HashMap<&str, Vec<&str>> = HashMap::new();
        if campaign_enabled {
            for (a, b) in &self.campaign.rails {
                if status.unsupplied.contains(a) && status.unsupplied.contains(b) {
                    rail_links.entry(a.as_str()).or_default().push(b.as_str());
                    rail_links.entry(b.as_str()).or_default().push(a.as_str());
                }
            }
        }

        let mut remaining: BTreeSet<String> = status.unsupplied;
        let mut components: Vec<Vec<String>> = Vec::new();
        while let Some(seed) = remaining.iter().next().cloned() {
            remaining.remove(&seed);
            let mut queue = VecDeque::new();
            queue.push_back(seed.clone());
            let mut comp = vec![seed];
            while let Some(cur) = queue.pop_front() {
                if let Some(neighbors) = adjacency.neighbors(&cur) {
                    for nb in neighbors {
                        if remaining.remove(nb) {
                            comp.push(nb.clone());
                            queue.push_back(nb.clone());
                        }
                    }
                }
                if let Some(linked) = rail_links.get(cur.as_str()) {
                    for &nb in linked {
                        if remaining.remove(nb) {
                            comp.push(nb.to_owned());
                            queue.push_back(nb.to_owned());
                        }
                    }
                }
            }
            comp.sort();
            components.push(comp);
        }

        let owner_by_tid: HashMap<String, String> = self
            .claims
            .iter()
            .map(|c| {
                (
                    c.territory.identity.raw_value.clone(),
                    c.identifier.id.clone(),
                )
            })
            .collect();

        let mut events = Vec::new();
        for comp in components {
            let mut border_tiles_by_nation: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for tid in &comp {
                if let Some(neighbors) = adjacency.neighbors(tid) {
                    for nb in neighbors {
                        if let Some(owner) = owner_by_tid.get(nb) {
                            if owner != nation_id {
                                border_tiles_by_nation
                                    .entry(owner.clone())
                                    .or_default()
                                    .insert(nb.clone());
                            }
                        }
                    }
                }
            }

            let max_count = border_tiles_by_nation
                .values()
                .map(BTreeSet::len)
                .max()
                .unwrap_or(0);
            let winner = if max_count > 0 {
                let top: Vec<&String> = border_tiles_by_nation
                    .iter()
                    .filter(|(_, tiles)| tiles.len() == max_count)
                    .map(|(nid, _)| nid)
                    .collect();
                if top.len() == 1 {
                    Some(top[0].clone())
                } else {
                    None
                }
            } else {
                None
            };

            let dropped: HashSet<&str> = comp.iter().map(String::as_str).collect();
            self.claims.retain(|c| {
                !(c.identifier.id == nation_id
                    && dropped.contains(c.territory.identity.raw_value.as_str()))
            });

            for tid in &comp {
                self.campaign.disconnected_turns.remove(tid);
                if let Some(ref winner_id) = winner {
                    if campaign_enabled {
                        crate::campaign::on_territory_captured(&mut self.campaign, tid);
                    }
                    self.claims.push(LegacyClaim {
                        identifier: StringId::new(winner_id.as_str()),
                        territory: LegacyClaimedTerritory {
                            identity: LegacyTerritoryIdentity {
                                raw_value: tid.clone(),
                            },
                            territory_type: TerritoryType::Plain,
                        },
                    });
                } else if campaign_enabled {
                    if let Some(s) = self.campaign.settlements.get_mut(tid) {
                        s.tier = s.tier.degrade();
                        s.turns_held = 0;
                    }
                    if let Some(b) = self.campaign.buildings.get_mut(tid) {
                        b.damaged = true;
                    }
                }
            }

            events.push(BlitzPocketEvent {
                from_nation_id: nation_id.to_owned(),
                to_nation_id: winner,
                tiles: comp,
            });
        }
        events
    }

    pub fn is_feature_enabled(&self, feature: Feature) -> bool {
        self.feature_flags
            .iter()
            .find(|f| f.feature == feature)
            .is_some_and(|f| f.enabled)
    }

    pub fn set_feature_enabled(&mut self, feature: Feature, enabled: bool) {
        if let Some(flag) = self.feature_flags.iter_mut().find(|f| f.feature == feature) {
            flag.enabled = enabled;
        } else if enabled {
            self.feature_flags
                .push(LegacyFeatureFlag { feature, enabled });
        }
        self.updated_time = LegacyInstant::now();
    }

    /// Returns an expiry message if this `SETUP` round has sat idle for 2 hours or longer.
    pub fn setup_expiry_message(&self, now_seconds: i64) -> Option<&'static str> {
        const TWO_HOURS: i64 = 2 * 60 * 60;
        if self.phase != GamePhase::Setup {
            return None;
        }
        if self.players.is_empty() {
            if now_seconds.saturating_sub(self.creation_time.seconds) >= TWO_HOURS {
                return Some("Round ended because no one joined it in 2 hours.");
            }
        } else if now_seconds.saturating_sub(self.updated_time.seconds) >= TWO_HOURS {
            return Some("Round ended because it was not started after 2 hours.");
        }
        None
    }

    pub fn current_player(&self) -> Option<&LegacyPlayer> {
        match self.phase {
            GamePhase::Active => self.players.front(),
            _ => None,
        }
    }

    pub fn current_nation(&self) -> Option<&LegacyNation> {
        let leader = self.current_player()?;
        self.nation_by_leader(&leader.identifier.id)
    }

    pub fn player(&self, id: &str) -> Option<&LegacyPlayer> {
        self.players.iter().find(|p| p.identifier.id == id)
    }

    pub fn nation(&self, id: &str) -> Option<&LegacyNation> {
        self.nations.iter().find(|n| n.identifier.id == id)
    }

    pub fn nation_by_leader(&self, player_id: &str) -> Option<&LegacyNation> {
        self.nations
            .iter()
            .find(|n| n.leader_identifier.id == player_id)
    }

    pub fn nation_by_territory(&self, territory_id: &str) -> Option<&LegacyNation> {
        let claim = self
            .claims
            .iter()
            .find(|c| c.territory.identity.raw_value == territory_id)?;
        self.nation(&claim.identifier.id)
    }

    pub fn claim_by_territory(&self, territory_id: &str) -> Option<&LegacyClaim> {
        self.claims
            .iter()
            .find(|c| c.territory.identity.raw_value == territory_id)
    }

    pub fn state_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.map_codename.hash(&mut hasher);
        let mut players: Vec<_> = self
            .players
            .iter()
            .map(|p| (p.identifier.id.as_str(), p.name.as_str()))
            .collect();
        players.sort_unstable();
        players.hash(&mut hasher);

        let mut nations: Vec<_> = self
            .nations
            .iter()
            .map(|n| {
                (
                    n.identifier.id.as_str(),
                    n.color_id,
                    n.leader_identifier.id.as_str(),
                )
            })
            .collect();
        nations.sort_unstable();
        nations.hash(&mut hasher);

        let mut claims: Vec<_> = self
            .claims
            .iter()
            .map(|c| {
                (
                    c.territory.identity.raw_value.as_str(),
                    c.territory.territory_type as u8,
                    c.identifier.id.as_str(),
                )
            })
            .collect();
        claims.sort_unstable();
        claims.hash(&mut hasher);
        if self.is_feature_enabled(Feature::Campaign) {
            for (tid, s) in &self.campaign.settlements {
                tid.hash(&mut hasher);
                (s.tier as u8).hash(&mut hasher);
            }
            for (tid, b) in &self.campaign.buildings {
                tid.hash(&mut hasher);
                (b.kind as u8).hash(&mut hasher);
                b.damaged.hash(&mut hasher);
            }
            for pair in &self.campaign.rails {
                pair.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    pub fn set_palette(&mut self, palette: LegacyPalette) -> Result<(), GameError> {
        if self.phase == GamePhase::Ended {
            return Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            ));
        }
        if palette == self.palette {
            return Err(GameError::InvalidState(
                "The provided palette is identical to the current palette, so no changes were made."
                    .to_owned(),
            ));
        }
        if palette.sorted_color_set.len() != self.constants.maximum_players as usize {
            return Err(GameError::InvalidState(format!(
                "The provided palette must have {} colors.",
                self.constants.maximum_players
            )));
        }
        self.palette = palette;
        Ok(())
    }

    pub fn select_map(&mut self, codename: impl Into<String>) -> Result<(), GameError> {
        self.updated_time = LegacyInstant::now();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Active => Err(GameError::InvalidState(
                "The map can only be set during the setup phase".to_owned(),
            )),
            GamePhase::Setup => {
                self.map_codename = codename.into();
                self.claims.clear();
                Ok(())
            }
        }
    }

    pub fn add_player(
        &mut self,
        id: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<LegacyPlayer, GameError> {
        self.updated_time = LegacyInstant::now();
        let id = id.into();
        let name = name.into();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Active => Err(GameError::InvalidState(
                "Players can only be added during the setup phase".to_owned(),
            )),
            GamePhase::Setup => {
                if self.players.iter().any(|p| p.identifier.id == id) {
                    return Err(GameError::InvalidState(
                        "A player with that identifier is already in the game".to_owned(),
                    ));
                }
                if self.players.len() >= self.constants.maximum_players as usize {
                    return Err(GameError::InvalidState(
                        "The player could not be added because the game is full".to_owned(),
                    ));
                }
                let player = LegacyPlayer {
                    identifier: StringId::new(id),
                    name,
                };
                self.players.push_back(player.clone());
                Ok(player)
            }
        }
    }

    pub fn remove_player(&mut self, player_id: &str) -> Result<(), GameError> {
        self.updated_time = LegacyInstant::now();
        if self.phase == GamePhase::Ended {
            return Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            ));
        }
        if !self.players.iter().any(|p| p.identifier.id == player_id) {
            return Err(GameError::InvalidState(
                "That player cannot be removed because they are not in the game".to_owned(),
            ));
        }
        let removed_nations: HashSet<String> = self
            .nations
            .iter()
            .filter(|n| n.leader_identifier.id == player_id)
            .map(|n| n.identifier.id.clone())
            .collect();
        let removed_tiles: HashSet<String> = self
            .claims
            .iter()
            .filter(|c| removed_nations.contains(&c.identifier.id))
            .map(|c| c.territory.identity.raw_value.clone())
            .collect();
        self.claims
            .retain(|c| !removed_nations.contains(&c.identifier.id));
        self.alliances.retain(|a| {
            !removed_nations.contains(&a.ally.id) && !removed_nations.contains(&a.coally.id)
        });
        for tid in &removed_tiles {
            self.campaign.settlements.remove(tid);
            self.campaign.buildings.remove(tid);
            self.campaign.disconnected_turns.remove(tid);
            self.campaign.protected_territories.remove(tid);
        }
        self.campaign
            .rails
            .retain(|(a, b)| !removed_tiles.contains(a) && !removed_tiles.contains(b));
        for nid in &removed_nations {
            self.campaign.economy.remove(nid);
        }
        self.nations.retain(|n| n.leader_identifier.id != player_id);
        self.players.retain(|p| p.identifier.id != player_id);
        Ok(())
    }

    pub fn create_nation(
        &mut self,
        color: &LegacyColor,
        leader_id: &str,
    ) -> Result<LegacyNation, GameError> {
        self.updated_time = LegacyInstant::now();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Active => Err(GameError::InvalidState(
                "Nations can only be created in the setup phase".to_owned(),
            )),
            GamePhase::Setup => {
                if !self.players.iter().any(|p| p.identifier.id == leader_id) {
                    return Err(GameError::InvalidState(
                        "A player must join the game before creating a nation".to_owned(),
                    ));
                }
                if self.nations.len() >= self.palette.sorted_color_set.len() {
                    return Err(GameError::InvalidState(
                        "The nation could not be formed because the maximum number of nations has already been reached"
                            .to_owned(),
                    ));
                }
                if self
                    .nations
                    .iter()
                    .any(|n| n.leader_identifier.id == leader_id)
                {
                    return Err(GameError::InvalidState(
                        "That player is already in another nation".to_owned(),
                    ));
                }
                if self.nations.iter().any(|n| n.color_id == color.order) {
                    return Err(GameError::InvalidState(
                        "A nation with that color is already in the game".to_owned(),
                    ));
                }
                let nation = LegacyNation {
                    identifier: StringId::new(Uuid::new_v4().to_string()),
                    color_id: color.order,
                    leader_identifier: StringId::new(leader_id),
                };
                self.nations.push(nation.clone());
                Ok(nation)
            }
        }
    }

    /// Read-only alliance status check (does NOT mutate `updated_time`).
    pub fn alliance_status(&self, ally: &str, coally: &str) -> AllianceStatus {
        if !self.is_feature_enabled(Feature::Alliances) || self.phase != GamePhase::Active {
            return AllianceStatus::None;
        }
        if ally == coally {
            return AllianceStatus::None;
        }
        let has_ab = self
            .alliances
            .iter()
            .any(|a| a.ally.id == ally && a.coally.id == coally);
        let has_ba = self
            .alliances
            .iter()
            .any(|a| a.ally.id == coally && a.coally.id == ally);
        match (has_ab, has_ba) {
            (true, true) => AllianceStatus::Complete,
            (true, false) => AllianceStatus::Outgoing,
            (false, true) => AllianceStatus::Incoming,
            (false, false) => AllianceStatus::None,
        }
    }

    pub fn allied_nation_ids(&self, nation_id: &str) -> HashSet<String> {
        if !self.is_feature_enabled(Feature::Alliances)
            || self.phase != GamePhase::Active
            || self.alliances.is_empty()
            || self.nation(nation_id).is_none()
        {
            return HashSet::new();
        }
        self.nations
            .iter()
            .filter(|n| {
                n.identifier.id != nation_id
                    && self.alliance_status(nation_id, &n.identifier.id) == AllianceStatus::Complete
            })
            .map(|n| n.identifier.id.clone())
            .collect()
    }

    /// Allied Right of Passage: returns this nation's owned tiles plus any allied tiles
    /// reachable from them through contiguous chains of owned/allied tiles.
    fn friendly_reach_set(&self, nation_id: &str, adjacency: &AdjacencyTable) -> HashSet<String> {
        let allies = self.allied_nation_ids(nation_id);
        let mut owned: HashSet<&str> = HashSet::new();
        let mut ally_tiles: HashSet<&str> = HashSet::new();
        for c in &self.claims {
            let tid = c.territory.identity.raw_value.as_str();
            if c.identifier.id == nation_id {
                owned.insert(tid);
            } else if allies.contains(&c.identifier.id) {
                ally_tiles.insert(tid);
            }
        }
        let mut passable: HashSet<String> = owned.iter().map(|s| (*s).to_owned()).collect();
        if ally_tiles.is_empty() {
            return passable;
        }
        let mut queue: VecDeque<String> = passable.iter().cloned().collect();
        while let Some(cur) = queue.pop_front() {
            if let Some(neighbors) = adjacency.neighbors(&cur) {
                for n in neighbors {
                    if ally_tiles.contains(n.as_str()) && passable.insert(n.clone()) {
                        queue.push_back(n.clone());
                    }
                }
            }
        }
        passable
    }

    pub fn claimable_territories(
        &self,
        nation_id: &str,
        adjacency: &AdjacencyTable,
    ) -> BTreeSet<String> {
        let allies = self.allied_nation_ids(nation_id);
        let mut blocked = HashSet::new();
        for c in &self.claims {
            if c.identifier.id == nation_id || allies.contains(&c.identifier.id) {
                blocked.insert(c.territory.identity.raw_value.as_str());
            }
        }
        let passable = self.friendly_reach_set(nation_id, adjacency);
        let mut out = BTreeSet::new();
        for id in &passable {
            if let Some(neighbors) = adjacency.neighbors(id) {
                for n in neighbors {
                    if !blocked.contains(n.as_str()) {
                        out.insert(n.clone());
                    }
                }
            }
        }
        out
    }

    fn reachable_claimable_count(
        &self,
        nation_id: &str,
        adjacency: &AdjacencyTable,
        limit: usize,
    ) -> usize {
        if limit == 0 {
            return 0;
        }
        let allies = self.allied_nation_ids(nation_id);
        let mut blocked: HashSet<&str> = HashSet::new();
        for c in &self.claims {
            let tid = c.territory.identity.raw_value.as_str();
            if c.identifier.id == nation_id || allies.contains(&c.identifier.id) {
                blocked.insert(tid);
            }
        }
        let passable = self.friendly_reach_set(nation_id, adjacency);
        let mut visited: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        for id in &passable {
            if let Some(neighbors) = adjacency.neighbors(id) {
                for n in neighbors {
                    if !blocked.contains(n.as_str()) && visited.insert(n.clone()) {
                        if visited.len() >= limit {
                            return limit;
                        }
                        queue.push_back(n.clone());
                    }
                }
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(neighbors) = adjacency.neighbors(&cur) {
                for n in neighbors {
                    if !blocked.contains(n.as_str()) && visited.insert(n.clone()) {
                        if visited.len() >= limit {
                            return limit;
                        }
                        queue.push_back(n.clone());
                    }
                }
            }
        }
        visited.len()
    }

    pub fn allowed_claim_amount(&self, nation_id: &str, adjacency: &AdjacencyTable) -> u32 {
        if self.mode == GameMode::Brawl && self.claims.len() != adjacency.len() {
            return 1;
        }
        let owned_count = self
            .claims
            .iter()
            .filter(|c| c.identifier.id == nation_id)
            .count();
        if owned_count == 0 {
            return 0;
        }
        let threshold = self.constants.claim_increase_threshold.max(1) as usize;
        let mut max_allowance =
            self.constants.initial_claim_amount + (owned_count / threshold) as u32;
        if self.is_feature_enabled(Feature::Campaign)
            && self
                .campaign
                .economy
                .get(nation_id)
                .is_some_and(|e| e.bombing_penalty_turns > 0)
        {
            max_allowance = max_allowance.saturating_sub(1).max(1);
        }
        let claimable = if self.mode == GameMode::Blitzkrieg {
            self.reachable_claimable_count(nation_id, adjacency, max_allowance as usize) as u32
        } else {
            self.claimable_territories(nation_id, adjacency).len() as u32
        };
        claimable.min(max_allowance)
    }

    pub fn start(
        &mut self,
        order: TurnOrder,
        reverse: bool,
        randomize_start: bool,
        rng: &mut impl Rng,
    ) -> Result<LegacyPlayer, GameError> {
        self.updated_time = LegacyInstant::now();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Active => Err(GameError::InvalidState(
                "A game can only be started in the setup phase".to_owned(),
            )),
            GamePhase::Setup => {
                if self.players.len() < self.constants.minimum_players as usize {
                    return Err(GameError::InvalidState(format!(
                        "A minimum of {} players is required to play",
                        self.constants.minimum_players
                    )));
                }
                if self.map_codename.is_empty() {
                    return Err(GameError::InvalidState(
                        "A valid map must be selected before starting the game".to_owned(),
                    ));
                }
                if self.nations.len() < self.players.len() {
                    return Err(GameError::InvalidState(
                        "All players must form a nation".to_owned(),
                    ));
                }
                if self.nations.len() > self.players.len() {
                    return Err(GameError::InvalidState(
                        "Critical error: Too many nations for the amount of players.".to_owned(),
                    ));
                }
                for n in &self.nations {
                    let count = self
                        .claims
                        .iter()
                        .filter(|c| c.identifier.id == n.identifier.id)
                        .count();
                    if count != 1 {
                        return Err(GameError::InvalidState(
                            "All nations must claim exactly one territory.".to_owned(),
                        ));
                    }
                }

                let mut ordered: Vec<LegacyPlayer> = self.players.drain(..).collect();
                match order {
                    TurnOrder::Standard => {
                        ordered.sort_by_key(|p| {
                            self.nation_by_leader(&p.identifier.id)
                                .map(|n| n.color_id)
                                .unwrap_or(i32::MAX)
                        });
                    }
                    TurnOrder::ReverseStandard => {
                        ordered.sort_by_key(|p| {
                            std::cmp::Reverse(
                                self.nation_by_leader(&p.identifier.id)
                                    .map(|n| n.color_id)
                                    .unwrap_or(i32::MIN),
                            )
                        });
                    }
                    TurnOrder::Random => {
                        ordered.shuffle(rng);
                    }
                }
                if reverse {
                    ordered.reverse();
                }
                if randomize_start && !ordered.is_empty() {
                    let shift = rng.gen_range(0..ordered.len());
                    ordered.rotate_left(shift);
                }
                self.players = VecDeque::from(ordered);
                self.phase = GamePhase::Active;
                Ok(self.players.front().cloned().expect("non-empty players"))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn claim(
        &mut self,
        nation_id: &str,
        territories: &[String],
        override_mode: ClaimOverride,
        adjacency: &AdjacencyTable,
        attack: &impl AttackResolver,
        rng: &mut impl Rng,
    ) -> Result<ClaimEvent, GameError> {
        self.claim_traced(
            nation_id,
            territories,
            override_mode,
            adjacency,
            attack,
            rng,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn claim_traced(
        &mut self,
        nation_id: &str,
        territories: &[String],
        override_mode: ClaimOverride,
        adjacency: &AdjacencyTable,
        attack: &impl AttackResolver,
        rng: &mut impl Rng,
        trace: bool,
    ) -> Result<ClaimEvent, GameError> {
        self.updated_time = LegacyInstant::now();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Setup => {
                if self.map_codename.is_empty() {
                    return Err(GameError::InvalidState(
                        "A valid map must be selected before claiming territories".to_owned(),
                    ));
                }
                if territories.len() != 1 {
                    return Err(GameError::InvalidState(
                        "Exactly one territory must be claimed during the setup phase.".to_owned(),
                    ));
                }
                let territory = &territories[0];
                let attacker = self
                    .nation(nation_id)
                    .cloned()
                    .ok_or_else(|| GameError::InvalidState("That nation does not exist".into()))?;
                let leader = self
                    .player(&attacker.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| GameError::InvalidState("That player does not exist".into()))?;
                if !adjacency.contains(territory) {
                    return Err(GameError::InvalidState(
                        "That territory does not exist on the current map".to_owned(),
                    ));
                }
                if self
                    .claims
                    .iter()
                    .any(|c| c.territory.identity.raw_value == *territory)
                {
                    return Err(GameError::InvalidState(
                        "That territory is already claimed by someone else".to_owned(),
                    ));
                }
                self.claims.retain(|c| {
                    !(c.identifier.id == nation_id
                        && c.territory.territory_type == TerritoryType::Capital)
                });
                let free_claim = LegacyClaim {
                    identifier: StringId::new(nation_id),
                    territory: LegacyClaimedTerritory {
                        identity: LegacyTerritoryIdentity {
                            raw_value: territory.clone(),
                        },
                        territory_type: TerritoryType::Capital,
                    },
                };
                self.claims.push(free_claim.clone());
                Ok(ClaimEvent {
                    attacker,
                    leader,
                    free_claims: vec![free_claim],
                    won_claims: Vec::new(),
                    defended_claims: Vec::new(),
                    stacked_attempts: Vec::new(),
                    steps: if trace {
                        vec![ClaimStep {
                            territory: territory.clone(),
                            outcome: "capital",
                            relocated_capital: None,
                            dice: None,
                        }]
                    } else {
                        Vec::new()
                    },
                })
            }
            GamePhase::Active => {
                if self.map_codename.is_empty() {
                    return Err(GameError::InvalidState(
                        "A valid map must be selected before claiming territories".to_owned(),
                    ));
                }
                let attacker = self
                    .nation(nation_id)
                    .cloned()
                    .ok_or_else(|| GameError::InvalidState("That nation does not exist".into()))?;
                let leader = self
                    .player(&attacker.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| GameError::InvalidState("That player does not exist".into()))?;
                if self.players.front().map(|p| p.identifier.id.as_str())
                    != Some(attacker.leader_identifier.id.as_str())
                {
                    return Err(GameError::InvalidState(
                        "It is not that player's turn".to_owned(),
                    ));
                }

                let campaign_enabled = self.is_feature_enabled(Feature::Campaign);
                let blitzkrieg = self.mode == GameMode::Blitzkrieg;

                // In Campaign mode (outside Blitzkrieg), allow repeating enemy-owned tiles for
                // concentrated attacks; unclaimed duplicates are rejected and classic/Blitzkrieg
                // deduplicates targets.
                let mut seen = HashSet::new();
                let mut targets: Vec<String> = Vec::with_capacity(territories.len());
                if campaign_enabled && !blitzkrieg {
                    let mut dup_unclaimed = Vec::new();
                    for t in territories {
                        let is_new = seen.insert(t.clone());
                        if !is_new {
                            let is_enemy = self
                                .claim_by_territory(t)
                                .is_some_and(|c| c.identifier.id != nation_id);
                            if !is_enemy {
                                dup_unclaimed.push(t.as_str());
                                continue;
                            }
                        }
                        targets.push(t.clone());
                    }
                    if !dup_unclaimed.is_empty() {
                        return Err(GameError::InvalidState(format!(
                            "Cannot stack claims on unclaimed territories: {}",
                            dup_unclaimed.join(", ")
                        )));
                    }
                } else {
                    for t in territories {
                        if seen.insert(t.clone()) {
                            targets.push(t.clone());
                        }
                    }
                }

                let invalid: Vec<&str> = targets
                    .iter()
                    .filter(|t| !adjacency.contains(t))
                    .map(String::as_str)
                    .collect();
                if !invalid.is_empty() {
                    return Err(GameError::InvalidState(format!(
                        "The following territories do not exist or are otherwise invalid: {}",
                        invalid.join(", ")
                    )));
                }

                let already_owned: Vec<&str> = targets
                    .iter()
                    .filter(|t| {
                        self.claims.iter().any(|c| {
                            c.identifier.id == nation_id && c.territory.identity.raw_value == **t
                        })
                    })
                    .map(String::as_str)
                    .collect();
                if !already_owned.is_empty() {
                    return Err(GameError::InvalidState(format!(
                        "The following territories are already claimed by you: {}",
                        already_owned.join(", ")
                    )));
                }

                let mut passable_ids = self.friendly_reach_set(nation_id, adjacency);
                let not_neighboring: Vec<&str> = if blitzkrieg {
                    // Snaking: each target may neighbor an owned/allied-passage tile or an earlier target in this turn.
                    let mut missing = Vec::new();
                    for t in &targets {
                        let touches_passable = adjacency
                            .neighbors(t)
                            .is_some_and(|ns| ns.iter().any(|n| passable_ids.contains(n.as_str())));
                        if touches_passable {
                            passable_ids.insert(t.clone());
                        } else {
                            missing.push(t.as_str());
                        }
                    }
                    missing
                } else {
                    targets
                        .iter()
                        .filter(|t| {
                            !adjacency.neighbors(t).is_some_and(|ns| {
                                ns.iter().any(|n| passable_ids.contains(n.as_str()))
                            })
                        })
                        .map(String::as_str)
                        .collect()
                };
                if !not_neighboring.is_empty() {
                    return Err(GameError::InvalidState(format!(
                        "The following territories are not neighboring your nation (or connected allies): {}",
                        not_neighboring.join(", ")
                    )));
                }

                let allies = self.allied_nation_ids(nation_id);
                if !allies.is_empty() {
                    let ally_territories: Vec<&str> = targets
                        .iter()
                        .filter(|t| {
                            self.claims.iter().any(|c| {
                                allies.contains(&c.identifier.id)
                                    && c.territory.identity.raw_value == **t
                            })
                        })
                        .map(String::as_str)
                        .collect();
                    if !ally_territories.is_empty() {
                        return Err(GameError::InvalidState(format!(
                            "The following territories belong to allies: {}",
                            ally_territories.join(", ")
                        )));
                    }
                }

                let allowed = self.allowed_claim_amount(nation_id, adjacency) as usize;
                if allowed == 0 {
                    return Err(GameError::InvalidState(format!(
                        "Trying to claim {} {} but unable to claim any territories.",
                        targets.len(),
                        if targets.len() == 1 {
                            "territory"
                        } else {
                            "territories"
                        }
                    )));
                }

                match override_mode {
                    ClaimOverride::None => {
                        if targets.len() != allowed {
                            return Err(GameError::InvalidState(format!(
                                "Trying to claim {} {} but must claim {} {}",
                                targets.len(),
                                if targets.len() == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                },
                                allowed,
                                if allowed == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                }
                            )));
                        }
                    }
                    ClaimOverride::Auto => {
                        if targets.len() > allowed {
                            return Err(GameError::InvalidState(format!(
                                "Trying to claim {} {} but cannot claim more than {} {}",
                                targets.len(),
                                if targets.len() == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                },
                                allowed,
                                if allowed == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                }
                            )));
                        }
                        if targets.len() < allowed {
                            if blitzkrieg {
                                let ally_tiles: HashSet<&str> = self
                                    .claims
                                    .iter()
                                    .filter(|c| allies.contains(&c.identifier.id))
                                    .map(|c| c.territory.identity.raw_value.as_str())
                                    .collect();
                                while targets.len() < allowed {
                                    let mut frontier: BTreeSet<String> = BTreeSet::new();
                                    for oid in &passable_ids {
                                        if let Some(ns) = adjacency.neighbors(oid) {
                                            for n in ns {
                                                if !passable_ids.contains(n)
                                                    && !seen.contains(n)
                                                    && !ally_tiles.contains(n.as_str())
                                                {
                                                    frontier.insert(n.clone());
                                                }
                                            }
                                        }
                                    }
                                    let mut candidates: Vec<String> =
                                        frontier.into_iter().collect();
                                    if candidates.is_empty() {
                                        break;
                                    }
                                    candidates.shuffle(rng);
                                    let chosen = candidates.swap_remove(0);
                                    passable_ids.insert(chosen.clone());
                                    seen.insert(chosen.clone());
                                    targets.push(chosen);
                                }
                            } else {
                                let mut claimable: Vec<String> = self
                                    .claimable_territories(nation_id, adjacency)
                                    .into_iter()
                                    .filter(|t| !seen.contains(t))
                                    .collect();
                                claimable.shuffle(rng);
                                for t in claimable.into_iter().take(allowed - targets.len()) {
                                    seen.insert(t.clone());
                                    targets.push(t);
                                }
                            }
                            if targets.len() != allowed {
                                return Err(GameError::InvalidState(format!(
                                    "Auto: Trying to claim {} {} but must claim {} {}",
                                    targets.len(),
                                    if targets.len() == 1 {
                                        "territory"
                                    } else {
                                        "territories"
                                    },
                                    allowed,
                                    if allowed == 1 {
                                        "territory"
                                    } else {
                                        "territories"
                                    }
                                )));
                            }
                        }
                    }
                    ClaimOverride::Exact => {
                        if targets.is_empty() {
                            return Err(GameError::InvalidState(
                                "Trying to claim 0 territories but must claim at least one territory"
                                    .to_owned(),
                            ));
                        }
                        if targets.len() > allowed {
                            return Err(GameError::InvalidState(format!(
                                "Trying to claim {} {} but cannot claim more than {} {}",
                                targets.len(),
                                if targets.len() == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                },
                                allowed,
                                if allowed == 1 {
                                    "territory"
                                } else {
                                    "territories"
                                }
                            )));
                        }
                    }
                }

                let mut free_claims = Vec::new();
                let mut won_claims = Vec::new();
                let mut defended_claims = Vec::new();
                let mut stack_counts: BTreeMap<String, usize> = BTreeMap::new();
                for t in &targets {
                    *stack_counts.entry(t.clone()).or_insert(0) += 1;
                }
                let mut stack_runs: BTreeMap<String, (usize, bool)> = BTreeMap::new();

                let mut steps = Vec::new();
                for territory_id in targets {
                    let mut step = ClaimStep {
                        territory: if trace {
                            territory_id.clone()
                        } else {
                            String::new()
                        },
                        outcome: "free",
                        relocated_capital: None,
                        dice: None,
                    };
                    let defender_id = self
                        .claim_by_territory(&territory_id)
                        .map(|c| c.identifier.id.clone());
                    if let Some(defender_id) = defender_id {
                        if defender_id == nation_id {
                            // Remaining stacked claim on a tile already captured earlier this turn.
                            if trace {
                                step.outcome = "already_captured";
                                steps.push(step);
                            }
                            continue;
                        }
                        if stack_counts.get(&territory_id).copied().unwrap_or(0) > 1 {
                            let entry =
                                stack_runs.entry(territory_id.clone()).or_insert((0, false));
                            entry.0 += 1;
                        }
                        if self.is_feature_enabled(Feature::Campaign) {
                            let econ = self.campaign.economy_mut(nation_id);
                            econ.ammo = econ.ammo.saturating_sub(1);
                        }
                        let captured = blitzkrieg
                            || if trace {
                                attack.success_with_dice(
                                    nation_id,
                                    &defender_id,
                                    &territory_id,
                                    adjacency,
                                    &self.claims,
                                    self.constants,
                                    rng,
                                    &mut step.dice,
                                )
                            } else {
                                attack.success(
                                    nation_id,
                                    &defender_id,
                                    &territory_id,
                                    adjacency,
                                    &self.claims,
                                    self.constants,
                                    rng,
                                )
                            };
                        step.outcome = if captured { "captured" } else { "defended" };
                        if captured {
                            if let Some(entry) = stack_runs.get_mut(&territory_id) {
                                entry.1 = true;
                            }
                            let mut was_capital = false;
                            self.claims.retain(|c| {
                                if c.identifier.id == defender_id
                                    && c.territory.identity.raw_value == territory_id
                                {
                                    was_capital =
                                        c.territory.territory_type == TerritoryType::Capital;
                                    false
                                } else {
                                    true
                                }
                            });
                            if was_capital && self.mode != GameMode::Regicide {
                                let defender_indices: Vec<usize> = self
                                    .claims
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, c)| c.identifier.id == defender_id)
                                    .map(|(idx, _)| idx)
                                    .collect();
                                if !defender_indices.is_empty() {
                                    let chosen =
                                        defender_indices[rng.gen_range(0..defender_indices.len())];
                                    if trace {
                                        step.relocated_capital = Some(
                                            self.claims[chosen]
                                                .territory
                                                .identity
                                                .raw_value
                                                .clone(),
                                        );
                                    }
                                    self.claims[chosen].territory.territory_type =
                                        TerritoryType::Capital;
                                }
                            }
                            if self.is_feature_enabled(Feature::Campaign) {
                                crate::campaign::on_territory_captured(
                                    &mut self.campaign,
                                    &territory_id,
                                );
                            }
                            let won = LegacyClaim {
                                identifier: StringId::new(nation_id),
                                territory: LegacyClaimedTerritory {
                                    identity: LegacyTerritoryIdentity {
                                        raw_value: territory_id,
                                    },
                                    territory_type: TerritoryType::Plain,
                                },
                            };
                            self.claims.push(won.clone());
                            won_claims.push(won);
                        } else if let Some(defended) = self.claim_by_territory(&territory_id) {
                            defended_claims.push(defended.clone());
                        }
                    } else {
                        let free = LegacyClaim {
                            identifier: StringId::new(nation_id),
                            territory: LegacyClaimedTerritory {
                                identity: LegacyTerritoryIdentity {
                                    raw_value: territory_id,
                                },
                                territory_type: TerritoryType::Plain,
                            },
                        };
                        self.claims.push(free.clone());
                        free_claims.push(free);
                    }
                    if trace {
                        steps.push(step);
                    }
                }

                let stacked_attempts: Vec<(String, usize, usize, bool)> = stack_runs
                    .into_iter()
                    .map(|(tid, (used, won))| {
                        let total = stack_counts.get(&tid).copied().unwrap_or(used);
                        (tid, used, total, won)
                    })
                    .collect();

                Ok(ClaimEvent {
                    attacker,
                    leader,
                    free_claims,
                    won_claims,
                    defended_claims,
                    stacked_attempts,
                    steps,
                })
            }
        }
    }

    pub fn update(
        &mut self,
        advance_turn: bool,
        adjacency: &AdjacencyTable,
    ) -> Result<UpdateEvent, GameError> {
        self.updated_time = LegacyInstant::now();
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Setup => Ok(UpdateEvent {
                current: None,
                previous: None,
                defeated: Vec::new(),
                end_reason: EndReason::None,
            }),
            GamePhase::Active => {
                let previous = self.players.front().cloned();
                let require_capital = self.mode == GameMode::Regicide;

                let surviving: HashSet<&str> = self
                    .claims
                    .iter()
                    .filter(|c| {
                        !require_capital || c.territory.territory_type == TerritoryType::Capital
                    })
                    .map(|c| c.identifier.id.as_str())
                    .collect();
                let defeated_ids: Vec<String> = self
                    .nations
                    .iter()
                    .filter(|n| !surviving.contains(n.identifier.id.as_str()))
                    .map(|n| n.leader_identifier.id.clone())
                    .collect();
                let mut defeated = Vec::new();
                for leader_id in defeated_ids {
                    if let Some(player) = self.player(&leader_id).cloned() {
                        defeated.push(player);
                        let _ = self.remove_player(&leader_id);
                    }
                }

                let mut end_reason = EndReason::None;
                if self.players.is_empty() {
                    end_reason = EndReason::NoPlayers;
                    self.phase = GamePhase::Ended;
                } else if self.players.len() == 1 {
                    end_reason = EndReason::Defeat;
                    self.phase = GamePhase::Ended;
                } else if self.is_allied_victory() {
                    end_reason = EndReason::AlliedVictory;
                    self.phase = GamePhase::Ended;
                } else if self.is_stalemate(adjacency) {
                    end_reason = EndReason::Stalemate;
                    self.phase = GamePhase::Ended;
                }

                if advance_turn && !self.players.is_empty() {
                    if let Some(front) = self.players.pop_front() {
                        self.players.push_back(front);
                    }
                }

                Ok(UpdateEvent {
                    current: self.players.front().cloned(),
                    previous,
                    defeated,
                    end_reason,
                })
            }
        }
    }

    pub fn ally(&mut self, ally_id: &str, coally_id: &str) -> Result<AllianceEvent, GameError> {
        self.updated_time = LegacyInstant::now();
        if !self.is_feature_enabled(Feature::Alliances) {
            return Err(GameError::InvalidState(
                "Alliances are not enabled in this game".to_owned(),
            ));
        }
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Setup => Err(GameError::InvalidState(
                "Alliances can only be made after the game has started".to_owned(),
            )),
            GamePhase::Active => {
                let ally_nation = self.nation(ally_id).cloned().ok_or_else(|| {
                    GameError::InvalidState(
                        "One of the players provided is not in the game.".into(),
                    )
                })?;
                let coally_nation = self.nation(coally_id).cloned().ok_or_else(|| {
                    GameError::InvalidState(
                        "One of the players provided is not in the game.".into(),
                    )
                })?;
                let ally_leader = self
                    .player(&ally_nation.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| {
                        GameError::InvalidState(
                            "One of the players provided is not in the game.".into(),
                        )
                    })?;
                let coally_leader = self
                    .player(&coally_nation.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| {
                        GameError::InvalidState(
                            "One of the players provided is not in the game.".into(),
                        )
                    })?;
                if ally_id == coally_id {
                    return Err(GameError::InvalidState(
                        "You cannot enter an alliance with yourself.".to_owned(),
                    ));
                }
                if self
                    .alliances
                    .iter()
                    .any(|a| a.ally.id == ally_id && a.coally.id == coally_id)
                {
                    return Err(GameError::InvalidState(
                        "You have already sent an alliance request to that person.".to_owned(),
                    ));
                }
                self.alliances.push(LegacyAlliance {
                    ally: StringId::new(ally_id),
                    coally: StringId::new(coally_id),
                });
                let status = self.alliance_status(ally_id, coally_id);
                let end_reason = if self.is_allied_victory() {
                    self.phase = GamePhase::Ended;
                    EndReason::AlliedVictory
                } else {
                    EndReason::None
                };
                Ok(AllianceEvent {
                    ally_nation,
                    ally_leader,
                    coally_nation,
                    coally_leader,
                    status,
                    end_reason,
                })
            }
        }
    }

    pub fn unally(&mut self, ally_id: &str, coally_id: &str) -> Result<AllianceEvent, GameError> {
        self.updated_time = LegacyInstant::now();
        if !self.is_feature_enabled(Feature::Alliances) {
            return Err(GameError::InvalidState(
                "Alliances are not enabled in this game".to_owned(),
            ));
        }
        match self.phase {
            GamePhase::Ended => Err(GameError::InvalidState(
                "A new game must be created in order to do that".to_owned(),
            )),
            GamePhase::Setup => Err(GameError::InvalidState(
                "Alliances can only be broken after the game has started".to_owned(),
            )),
            GamePhase::Active => {
                let ally_nation = self.nation(ally_id).cloned().ok_or_else(|| {
                    GameError::InvalidState(
                        "One of the players provided is not in the game.".into(),
                    )
                })?;
                let coally_nation = self.nation(coally_id).cloned().ok_or_else(|| {
                    GameError::InvalidState(
                        "One of the players provided is not in the game.".into(),
                    )
                })?;
                let ally_leader = self
                    .player(&ally_nation.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| {
                        GameError::InvalidState(
                            "One of the players provided is not in the game.".into(),
                        )
                    })?;
                let coally_leader = self
                    .player(&coally_nation.leader_identifier.id)
                    .cloned()
                    .ok_or_else(|| {
                        GameError::InvalidState(
                            "One of the players provided is not in the game.".into(),
                        )
                    })?;
                if ally_id == coally_id {
                    return Err(GameError::InvalidState(
                        "You cannot break an alliance with yourself.".to_owned(),
                    ));
                }
                self.alliances.retain(|a| {
                    !((a.ally.id == ally_id && a.coally.id == coally_id)
                        || (a.ally.id == coally_id && a.coally.id == ally_id))
                });
                let status = self.alliance_status(ally_id, coally_id);
                Ok(AllianceEvent {
                    ally_nation,
                    ally_leader,
                    coally_nation,
                    coally_leader,
                    status,
                    end_reason: EndReason::None,
                })
            }
        }
    }

    /// Voluntarily transfer one or more non-capital territories to a mutual ally.
    pub fn give_territories(
        &mut self,
        from_nation_id: &str,
        to_nation_id: &str,
        territories: &[String],
    ) -> Result<GiveEvent, GameError> {
        if self.phase != GamePhase::Active {
            return Err(GameError::InvalidState(
                "Territories can only be given during an active game.".to_owned(),
            ));
        }
        if !self.is_feature_enabled(Feature::Alliances) {
            return Err(GameError::InvalidState(
                "Alliances are not enabled for this game.".to_owned(),
            ));
        }
        if from_nation_id == to_nation_id {
            return Err(GameError::InvalidState(
                "You cannot give territories to yourself.".to_owned(),
            ));
        }
        if !self
            .allied_nation_ids(from_nation_id)
            .contains(to_nation_id)
        {
            return Err(GameError::InvalidState(
                "You can only give territories to a mutual ally.".to_owned(),
            ));
        }
        if territories.is_empty() {
            return Err(GameError::InvalidState(
                "Please specify at least one territory.".to_owned(),
            ));
        }

        let from_nation = self
            .nation(from_nation_id)
            .ok_or_else(|| GameError::InvalidState("Your nation was not found.".to_owned()))?
            .clone();
        let to_nation = self
            .nation(to_nation_id)
            .ok_or_else(|| GameError::InvalidState("Target ally nation was not found.".to_owned()))?
            .clone();
        let from_leader = self
            .player(&from_nation.leader_identifier.id)
            .cloned()
            .ok_or_else(|| GameError::InvalidState("Your player was not found.".to_owned()))?;
        let to_leader = self
            .player(&to_nation.leader_identifier.id)
            .cloned()
            .ok_or_else(|| {
                GameError::InvalidState("Target ally player was not found.".to_owned())
            })?;

        let mut unique: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for raw in territories {
            let tid = raw.trim().to_ascii_uppercase();
            if !tid.is_empty() && seen.insert(tid.clone()) {
                unique.push(tid);
            }
        }
        if unique.is_empty() {
            return Err(GameError::InvalidState(
                "Please specify at least one territory.".to_owned(),
            ));
        }

        let owned_count = self
            .claims
            .iter()
            .filter(|c| c.identifier.id == from_nation_id)
            .count();
        if unique.len() >= owned_count {
            return Err(GameError::InvalidState(
                "You must keep at least 1 territory.".to_owned(),
            ));
        }

        for tid in &unique {
            let Some(claim) = self
                .claims
                .iter()
                .find(|c| c.territory.identity.raw_value == *tid)
            else {
                return Err(GameError::InvalidState(format!(
                    "Territory `{tid}` is not claimed."
                )));
            };
            if claim.identifier.id != from_nation_id {
                return Err(GameError::InvalidState(format!(
                    "You do not own territory `{tid}`."
                )));
            }
            if claim.territory.territory_type == TerritoryType::Capital {
                return Err(GameError::InvalidState(format!(
                    "You cannot give away your capital (`{tid}`)."
                )));
            }
        }

        let to_ident = to_nation.identifier.clone();
        for claim in &mut self.claims {
            if seen.contains(&claim.territory.identity.raw_value) {
                claim.identifier = to_ident.clone();
            }
        }
        self.updated_time = LegacyInstant::now();

        Ok(GiveEvent {
            from_leader,
            to_leader,
            transferred: unique,
        })
    }

    fn is_allied_victory(&self) -> bool {
        if !self.is_feature_enabled(Feature::Alliances) {
            return false;
        }
        for i in 0..self.nations.len() {
            for j in (i + 1)..self.nations.len() {
                let a = &self.nations[i].identifier.id;
                let b = &self.nations[j].identifier.id;
                if self.alliance_status(a, b) != AllianceStatus::Complete {
                    return false;
                }
            }
        }
        true
    }

    fn is_stalemate(&self, adjacency: &AdjacencyTable) -> bool {
        if self.nations.is_empty() {
            return true;
        }
        let mut owner_by_territory: HashMap<&str, &str> = HashMap::with_capacity(self.claims.len());
        let mut territories_by_nation: HashMap<&str, Vec<&str>> =
            HashMap::with_capacity(self.nations.len());
        for c in &self.claims {
            let tid = c.territory.identity.raw_value.as_str();
            let owner = c.identifier.id.as_str();
            owner_by_territory.insert(tid, owner);
            territories_by_nation.entry(owner).or_default().push(tid);
        }
        let alliances_enabled =
            self.is_feature_enabled(Feature::Alliances) && !self.alliances.is_empty();
        let active_nations: HashSet<&str> = self
            .nations
            .iter()
            .map(|n| n.identifier.id.as_str())
            .collect();

        for nation in &self.nations {
            let nid = nation.identifier.id.as_str();
            let Some(owned) = territories_by_nation.get(nid) else {
                continue;
            };
            let threshold = self.constants.claim_increase_threshold.max(1) as usize;
            let allowed = self.constants.initial_claim_amount + (owned.len() / threshold) as u32;
            if allowed == 0 {
                continue;
            }
            for tid in owned {
                if let Some(neighbors) = adjacency.neighbors(tid) {
                    for neighbor in neighbors {
                        match owner_by_territory.get(neighbor.as_str()) {
                            None => return false,
                            Some(&other) if other != nid => {
                                if !alliances_enabled
                                    || !active_nations.contains(other)
                                    || self.alliance_status(nid, other) != AllianceStatus::Complete
                                {
                                    return false;
                                }
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod trace_tests {
    use super::*;
    use rand::{rngs::StdRng, SeedableRng};

    #[test]
    fn combat_trace_keeps_the_outcome_and_rng_sequence() {
        let attack = Dice {
            amount: 3,
            sides: 8,
        };
        let defense = Dice {
            amount: 2,
            sides: 6,
        };
        for seed in 0..64 {
            let mut normal_rng = StdRng::seed_from_u64(seed);
            let mut traced_rng = normal_rng.clone();
            let mut dice = None;
            assert_eq!(
                roll_combat(attack, defense, &mut normal_rng, None),
                roll_combat(attack, defense, &mut traced_rng, Some(&mut dice))
            );
            let dice = dice.unwrap();
            assert_eq!(dice.attack.len(), 3);
            assert_eq!(dice.defense.len(), 2);
            assert!(dice.attack.iter().all(|&roll| (1..=8).contains(&roll)));
            assert!(dice.defense.iter().all(|&roll| (1..=6).contains(&roll)));
            assert_eq!(normal_rng.gen::<u64>(), traced_rng.gen::<u64>());
        }
    }
}
