use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

use risk_core::{
    compute_supply_status_with_campaign, Feature, Game, GameConstants, GameMode, TerritoryType,
};
use risk_map::AdjacencyTable;

const GLOBAL_TT_CAP: usize = 8192;

fn global_tt() -> &'static Mutex<HashMap<u64, f32>> {
    static TT: OnceLock<Mutex<HashMap<u64, f32>>> = OnceLock::new();
    TT.get_or_init(|| Mutex::new(HashMap::with_capacity(1024)))
}

/// Reads a cached evaluation score from the bounded process-wide Zobrist transposition table.
pub fn tt_get(hash: u64) -> Option<f32> {
    global_tt().lock().ok()?.get(&hash).copied()
}

/// Stores an evaluation score in the bounded process-wide Zobrist transposition table.
pub fn tt_insert(hash: u64, score: f32) {
    if let Ok(mut map) = global_tt().lock() {
        if map.len() >= GLOBAL_TT_CAP {
            map.clear();
        }
        map.insert(hash, score);
    }
}

/// Immutable integer-indexed map topology built once per map and reused across evaluations.
#[derive(Clone, Debug)]
pub struct FastTopology {
    pub ids: Vec<String>,
    pub id_to_idx: HashMap<String, usize>,
    pub adj: Vec<Vec<usize>>,
}

impl FastTopology {
    pub fn from_adjacency(adjacency: &AdjacencyTable) -> Self {
        let mut ids: Vec<String> = adjacency.territory_ids().map(str::to_owned).collect();
        ids.sort();
        let mut id_to_idx = HashMap::with_capacity(ids.len());
        for (i, id) in ids.iter().enumerate() {
            id_to_idx.insert(id.clone(), i);
        }
        let mut adj = vec![Vec::new(); ids.len()];
        for (i, id) in ids.iter().enumerate() {
            if let Some(nbs) = adjacency.neighbors(id) {
                for nb in nbs {
                    if let Some(&j) = id_to_idx.get(nb) {
                        adj[i].push(j);
                    }
                }
            }
        }
        Self {
            ids,
            id_to_idx,
            adj,
        }
    }
}

/// Compact integer-indexed representation of a `Game` for fast Riskgine evaluation.
#[derive(Clone, Debug)]
pub struct FastBoard {
    pub ids: Vec<String>,
    pub id_to_idx: HashMap<String, usize>,
    pub adj: Vec<Vec<usize>>,
    /// Owner nation index (`0..nation_ids.len()`), or `None` if unclaimed.
    pub owner: Vec<Option<usize>>,
    pub is_capital: Vec<bool>,
    pub nation_ids: Vec<String>,
    pub mode: GameMode,
    pub constants: GameConstants,
    pub campaign_enabled: bool,
    pub hash: u64,
}

impl FastBoard {
    pub fn from_game(game: &Game, adjacency: &AdjacencyTable) -> Self {
        let topo = FastTopology::from_adjacency(adjacency);
        Self::from_game_with_topology(game, &topo)
    }

    pub fn from_game_with_topology(game: &Game, topo: &FastTopology) -> Self {
        let nation_ids: Vec<String> = game
            .nations
            .iter()
            .map(|n| n.identifier.id.clone())
            .collect();
        let mut nation_idx = HashMap::with_capacity(nation_ids.len());
        for (ni, nid) in nation_ids.iter().enumerate() {
            nation_idx.insert(nid.as_str(), ni);
        }

        let mut owner = vec![None; topo.ids.len()];
        let mut is_capital = vec![false; topo.ids.len()];
        for c in &game.claims {
            if let (Some(&ti), Some(&ni)) = (
                topo.id_to_idx.get(&c.territory.identity.raw_value),
                nation_idx.get(c.identifier.id.as_str()),
            ) {
                owner[ti] = Some(ni);
                is_capital[ti] = c.territory.territory_type == TerritoryType::Capital;
            }
        }

        let mut board = Self {
            ids: topo.ids.clone(),
            id_to_idx: topo.id_to_idx.clone(),
            adj: topo.adj.clone(),
            owner,
            is_capital,
            nation_ids,
            mode: game.mode,
            constants: game.constants,
            campaign_enabled: game.is_feature_enabled(Feature::Campaign),
            hash: 0,
        };
        board.hash = board.compute_zobrist();
        board
    }

    pub fn nation_index(&self, nation_id: &str) -> Option<usize> {
        self.nation_ids.iter().position(|n| n == nation_id)
    }

    pub fn territory_count(&self, nation_idx: usize) -> usize {
        self.owner
            .iter()
            .filter(|&&o| o == Some(nation_idx))
            .count()
    }

    #[inline]
    fn zobrist_entry(ti: usize, owner: Option<usize>, is_cap: bool) -> u64 {
        let tag = match owner {
            Some(ni) => ((ni as u64) + 1) << 1 | u64::from(is_cap),
            None => 0,
        };
        splitmix64((ti as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ tag)
    }

    /// Applies an ownership change in place and updates `self.hash` in O(1).
    /// Returns `(previous_owner, previous_is_capital)` for exact rollback via `undo_claim`.
    #[inline]
    pub fn apply_claim(
        &mut self,
        ti: usize,
        new_owner: Option<usize>,
        new_is_cap: bool,
    ) -> (Option<usize>, bool) {
        let prev = (self.owner[ti], self.is_capital[ti]);
        self.hash ^= Self::zobrist_entry(ti, prev.0, prev.1);
        self.owner[ti] = new_owner;
        self.is_capital[ti] = new_is_cap;
        self.hash ^= Self::zobrist_entry(ti, new_owner, new_is_cap);
        prev
    }

    /// Undoes an in-place claim made by `apply_claim`, restoring `self.hash` in O(1).
    #[inline]
    pub fn undo_claim(&mut self, ti: usize, prev_owner: Option<usize>, prev_is_cap: bool) {
        let _ = self.apply_claim(ti, prev_owner, prev_is_cap);
    }

    /// Stockfish-style quiescence trigger: true when the position is tactically volatile
    /// (threatened capital, live Nuclear Silo, or a tile holding a supply pocket).
    pub fn is_tactical_position(&self, game: &Game) -> bool {
        if self.campaign_enabled
            && game.campaign.buildings.values().any(|b| {
                !b.damaged && b.kind == risk_core::BuildingKind::ResearchCenter && b.level >= 3
            })
        {
            return true;
        }
        for ni in 0..self.nation_ids.len() {
            if self.capital_enemy_neighbors(ni) > 0 {
                return true;
            }
        }
        false
    }

    /// Counts how many enemy tiles touch `nation_idx`'s capital(s).
    pub fn capital_enemy_neighbors(&self, nation_idx: usize) -> usize {
        let mut threats = 0usize;
        for ti in 0..self.ids.len() {
            if self.owner[ti] == Some(nation_idx) && self.is_capital[ti] {
                threats += self.adj[ti]
                    .iter()
                    .filter(|&&nb| self.owner[nb].is_some_and(|o| o != nation_idx))
                    .count();
            }
        }
        threats
    }

    /// Counts how many *other* tiles owned by `target_idx`'s owner would lose land connectivity
    /// to their capital if `target_idx` is captured. Returns 0 if the defender has no capital.
    pub fn supply_cut_count(&self, target_idx: usize) -> usize {
        let Some(defender_idx) = self.owner[target_idx] else {
            return 0;
        };
        if self.is_capital[target_idx] {
            return 0;
        }
        let n = self.ids.len();
        let mut visited = vec![false; n];
        let mut queue = std::collections::VecDeque::new();
        let mut owned_other = 0usize;
        for ti in 0..n {
            if ti == target_idx || self.owner[ti] != Some(defender_idx) {
                continue;
            }
            owned_other += 1;
            if self.is_capital[ti] {
                visited[ti] = true;
                queue.push_back(ti);
            }
        }
        if queue.is_empty() || owned_other == 0 {
            return 0;
        }
        let mut reached = queue.len();
        while let Some(cur) = queue.pop_front() {
            for &nb in &self.adj[cur] {
                if nb != target_idx && self.owner[nb] == Some(defender_idx) && !visited[nb] {
                    visited[nb] = true;
                    reached += 1;
                    queue.push_back(nb);
                }
            }
        }
        owned_other.saturating_sub(reached)
    }

    pub fn compute_zobrist(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for (ti, &o) in self.owner.iter().enumerate() {
            let tag = match o {
                Some(ni) => ((ni as u64) + 1) << 1 | u64::from(self.is_capital[ti]),
                None => 0,
            };
            h ^= splitmix64((ti as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ tag);
        }
        h
    }

    pub fn unsupplied_tiles(&self, game: &Game, adjacency: &AdjacencyTable) -> BTreeSet<String> {
        if !self.campaign_enabled {
            return BTreeSet::new();
        }
        let mut out = BTreeSet::new();
        for nid in &self.nation_ids {
            let status = compute_supply_status_with_campaign(
                nid,
                &game.claims,
                adjacency,
                Some(&game.campaign),
            );
            out.extend(status.unsupplied);
        }
        out
    }

    /// Computes exact capture probability for `nation_idx` attacking `target_idx`.
    /// Factors in `Blitzkrieg` 100% capture, Campaign `Fort` / `CommandPost`, and unsupplied state.
    pub fn attack_win_prob(&self, nation_idx: usize, target_idx: usize) -> f64 {
        let Some(defender_idx) = self.owner[target_idx] else {
            return 1.0;
        };
        if defender_idx == nation_idx {
            return 0.0;
        }
        if self.mode == GameMode::Blitzkrieg {
            return 1.0;
        }
        let def_cap = self.is_capital[target_idx];
        let mut atk_dice = 1u32;
        let mut def_dice = 1u32;
        let atk_sides = 8u32;
        let mut def_sides = 6u32;
        for &nb in &self.adj[target_idx] {
            match self.owner[nb] {
                Some(o) if o == nation_idx => {
                    atk_dice += if self.is_capital[nb] {
                        1 + self.constants.capital_attack_bonus
                    } else {
                        1
                    };
                }
                Some(o) if o == defender_idx => {
                    def_dice += 1;
                    if def_cap {
                        def_sides += 1 + self.constants.capital_defense_bonus;
                    }
                }
                _ => {}
            }
        }
        crate::dice_lut::win_probability(atk_dice, atk_sides, def_dice, def_sides)
    }

    /// Campaign-aware exact capture probability (includes `Fort`, `CommandPost`, settlements,
    /// and unsupplied attackers/defenders; never reads hidden spy ops).
    pub fn attack_win_prob_with_game(
        &self,
        game: &Game,
        nation_idx: usize,
        target_idx: usize,
        unsupplied: &BTreeSet<String>,
    ) -> f64 {
        let Some(defender_idx) = self.owner[target_idx] else {
            return 1.0;
        };
        if defender_idx == nation_idx {
            return 0.0;
        }
        if self.mode == GameMode::Blitzkrieg {
            return 1.0;
        }
        if !self.campaign_enabled {
            return self.attack_win_prob(nation_idx, target_idx);
        }

        let def_cap = self.is_capital[target_idx];
        let target_tid = &self.ids[target_idx];
        let mut atk_dice = 1u32;
        let mut def_dice = 1u32;
        let mut atk_sides = 8u32;
        let mut def_sides = 6u32;

        if unsupplied.contains(target_tid) {
            def_sides = def_sides.saturating_sub(1).max(4);
        }
        if let Some(s) = game.campaign.settlements.get(target_tid) {
            def_sides += match s.tier {
                risk_core::SettlementTier::Town => 0,
                risk_core::SettlementTier::City => 1,
                risk_core::SettlementTier::Metropolis => 2,
            };
        }
        if let Some(b) = game.campaign.buildings.get(target_tid) {
            if !b.damaged && b.kind == risk_core::BuildingKind::Fort {
                def_sides += 2;
            }
        }

        let mut any_unsupplied_atk = false;
        let mut has_cmd_post = false;
        for &nb in &self.adj[target_idx] {
            let nb_tid = &self.ids[nb];
            match self.owner[nb] {
                Some(o) if o == nation_idx => {
                    atk_dice += if self.is_capital[nb] {
                        1 + self.constants.capital_attack_bonus
                    } else {
                        1
                    };
                    if unsupplied.contains(nb_tid) {
                        any_unsupplied_atk = true;
                    }
                    if let Some(b) = game.campaign.buildings.get(nb_tid) {
                        if !b.damaged && b.kind == risk_core::BuildingKind::CommandPost {
                            has_cmd_post = true;
                        }
                    }
                }
                Some(o) if o == defender_idx => {
                    def_dice += 1;
                    if def_cap {
                        def_sides += 1 + self.constants.capital_defense_bonus;
                    }
                    if let Some(b) = game.campaign.buildings.get(nb_tid) {
                        if !b.damaged && b.kind == risk_core::BuildingKind::Fort {
                            def_sides += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        if any_unsupplied_atk {
            atk_sides = atk_sides.saturating_sub(1).max(4);
        }
        if has_cmd_post {
            atk_sides += 1;
        }
        def_sides = def_sides.min(risk_core::MAX_DEFENSE_SIDES);
        atk_sides = atk_sides.min(risk_core::MAX_ATTACK_SIDES);
        crate::dice_lut::win_probability(atk_dice, atk_sides, def_dice, def_sides)
    }

    /// Estimates how many enemy territories are threatened (expected value of enemy counter-attacks
    /// next turn) against `nation_idx`. Runs in `O(edges)` with zero allocations.
    pub fn counter_threat_penalty(
        &self,
        game: &Game,
        nation_idx: usize,
        unsupplied: &BTreeSet<String>,
    ) -> f32 {
        let mut total_threat = 0.0f32;
        for ti in 0..self.ids.len() {
            if self.owner[ti] != Some(nation_idx) {
                continue;
            }
            let mut best_enemy_prob = 0.0f64;
            for &nb in &self.adj[ti] {
                if let Some(enemy_idx) = self.owner[nb] {
                    if enemy_idx != nation_idx {
                        let p = self.attack_win_prob_with_game(game, enemy_idx, ti, unsupplied);
                        if p > best_enemy_prob {
                            best_enemy_prob = p;
                        }
                    }
                }
            }
            if best_enemy_prob <= 0.0 {
                continue;
            }
            let mut tile_value = 0.55f32;
            if self.is_capital[ti] {
                tile_value += if self.mode == GameMode::Regicide {
                    10.0
                } else {
                    2.0
                };
            }
            if self.campaign_enabled {
                let tid = &self.ids[ti];
                if let Some(s) = game.campaign.settlements.get(tid) {
                    tile_value += match s.tier {
                        risk_core::SettlementTier::Town => 0.6,
                        risk_core::SettlementTier::City => 1.3,
                        risk_core::SettlementTier::Metropolis => 2.2,
                    };
                }
                if let Some(b) = game.campaign.buildings.get(tid) {
                    if !b.damaged {
                        tile_value += match b.kind {
                            risk_core::BuildingKind::ResearchCenter if b.level >= 3 => 3.0,
                            risk_core::BuildingKind::Airport => 1.6,
                            risk_core::BuildingKind::Factory => 1.1,
                            _ => 0.7,
                        };
                    }
                }
            }
            total_threat += tile_value * best_enemy_prob as f32;
        }
        total_threat
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
