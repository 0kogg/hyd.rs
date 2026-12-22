use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use risk_core::{
    compute_supply_status_with_allies, AllianceStatus, BuildingKind, Feature, Game, GameConstants,
    GameMode, SettlementTier, TerritoryType,
};
use risk_map::AdjacencyTable;

/// Bump whenever evaluation logic or weights change so cached `EvalKey`s cannot go stale.
pub const EVALUATOR_VERSION: u32 = 71;

/// Inline stack capacity in 64-bit words (`5 * 64 = 320` territories, covering all 17 bundled
/// maps including `europe` at 303 with zero heap allocations).
const BITSET_INLINE_WORDS: usize = 5;

/// Compact stack-first bitset (`[u64; 5]` up to 320 tiles, heap fallback above 320).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitset {
    inline: [u64; BITSET_INLINE_WORDS],
    extra: Option<Vec<u64>>,
}

impl Bitset {
    #[inline]
    pub fn new(num_bits: usize) -> Self {
        let total_words = num_bits.div_ceil(64);
        let extra = if total_words > BITSET_INLINE_WORDS {
            Some(vec![0u64; total_words - BITSET_INLINE_WORDS])
        } else {
            None
        };
        Self {
            inline: [0u64; BITSET_INLINE_WORDS],
            extra,
        }
    }

    #[inline]
    pub fn set(&mut self, i: usize) {
        let w = i / 64;
        let bit = 1u64 << (i & 63);
        if w < BITSET_INLINE_WORDS {
            self.inline[w] |= bit;
        } else if let Some(ref mut ext) = self.extra {
            ext[w - BITSET_INLINE_WORDS] |= bit;
        }
    }

    #[inline]
    pub fn clear(&mut self, i: usize) {
        let w = i / 64;
        let mask = !(1u64 << (i & 63));
        if w < BITSET_INLINE_WORDS {
            self.inline[w] &= mask;
        } else if let Some(ref mut ext) = self.extra {
            ext[w - BITSET_INLINE_WORDS] &= mask;
        }
    }

    #[inline]
    pub fn contains(&self, i: usize) -> bool {
        let w = i / 64;
        let bit = 1u64 << (i & 63);
        if w < BITSET_INLINE_WORDS {
            (self.inline[w] & bit) != 0
        } else if let Some(ref ext) = self.extra {
            ext.get(w - BITSET_INLINE_WORDS)
                .is_some_and(|x| (*x & bit) != 0)
        } else {
            false
        }
    }

    #[inline]
    pub fn count_ones(&self) -> usize {
        let mut total: usize = self.inline.iter().map(|w| w.count_ones() as usize).sum();
        if let Some(ref ext) = self.extra {
            total += ext.iter().map(|w| w.count_ones() as usize).sum::<usize>();
        }
        total
    }

    #[inline]
    pub fn or_assign(&mut self, other: &Self) {
        for (a, b) in self.inline.iter_mut().zip(other.inline.iter()) {
            *a |= *b;
        }
        if let (Some(ref mut a), Some(ref b)) = (&mut self.extra, &other.extra) {
            for (x, y) in a.iter_mut().zip(b.iter()) {
                *x |= *y;
            }
        }
    }

    #[inline]
    pub fn and_not_assign(&mut self, other: &Self) {
        for (a, b) in self.inline.iter_mut().zip(other.inline.iter()) {
            *a &= !*b;
        }
        if let (Some(ref mut a), Some(ref b)) = (&mut self.extra, &other.extra) {
            for (x, y) in a.iter_mut().zip(b.iter()) {
                *x &= !*y;
            }
        }
    }
}

/// Complete collision-safe key for per-search transposition caching.
/// Prevents reusing scores across maps, rulesets, alliances, or player perspectives.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct EvalKey {
    pub position_hash: u64,
    pub map_hash: u64,
    pub rules_hash: u64,
    pub perspective: u16,
    pub evaluator_version: u32,
}

/// Incremental O(degree)-maintained per-nation positional counters kept exact across
/// `apply_claim` / `undo_claim` / `rollback_to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalState {
    pub territory_count: Vec<u16>,
    pub interior_count: Vec<u16>,
    pub frontier_count: Vec<u16>,
    pub exposed_cap_edges: Vec<u16>,
    pub unclaimed_count: u32,
}

impl EvalState {
    /// Reuses existing allocations when copying another state (used by reusable search workspaces).
    pub fn copy_from(&mut self, other: &EvalState) {
        self.territory_count.clear();
        self.territory_count
            .extend_from_slice(&other.territory_count);
        self.interior_count.clear();
        self.interior_count.extend_from_slice(&other.interior_count);
        self.frontier_count.clear();
        self.frontier_count.extend_from_slice(&other.frontier_count);
        self.exposed_cap_edges.clear();
        self.exposed_cap_edges
            .extend_from_slice(&other.exposed_cap_edges);
        self.unclaimed_count = other.unclaimed_count;
    }

    pub fn recompute(board: &FastBoard) -> Self {
        let n_nations = board.nation_ids.len();
        let n_tiles = board.num_tiles();
        let mut st = Self {
            territory_count: vec![0; n_nations],
            interior_count: vec![0; n_nations],
            frontier_count: vec![0; n_nations],
            exposed_cap_edges: vec![0; n_nations],
            unclaimed_count: 0,
        };
        for ti in 0..n_tiles {
            match board.owner[ti] {
                None => st.unclaimed_count += 1,
                Some(ni) => {
                    st.territory_count[ni] += 1;
                    let mut enemy_nbs = 0u16;
                    for &nb in board.adj(ti) {
                        if let Some(other) = board.owner[nb] {
                            if other != ni && !board.are_allied(ni, other) {
                                enemy_nbs += 1;
                            }
                        }
                    }
                    if enemy_nbs > 0 {
                        st.frontier_count[ni] += 1;
                        if board.is_capital[ti] {
                            st.exposed_cap_edges[ni] += enemy_nbs;
                        }
                    } else {
                        st.interior_count[ni] += 1;
                    }
                }
            }
        }
        st
    }
}

/// Public Campaign feature cache indexed by integer tile/nation index so MCTS rollouts
/// factor in visible buildings, settlements, silos, and supply with zero string lookups.
#[derive(Clone, Debug)]
pub struct CampaignCache {
    pub tile_bonus: Vec<f32>,
    pub tile_income: Vec<f32>,
    pub tile_is_ammo_camp: Bitset,
    pub tile_is_silo: Bitset,
    pub tile_unsupplied: Bitset,
    pub nation_misc_bonus: Vec<f32>,
}

impl CampaignCache {
    pub fn build(game: &Game, board: &FastBoard, unsupplied: &BTreeSet<String>) -> Self {
        let n_tiles = board.num_tiles();
        let mut tile_bonus = vec![0.0f32; n_tiles];
        let mut tile_income = vec![0.0f32; n_tiles];
        let mut tile_is_ammo_camp = Bitset::new(n_tiles);
        let mut tile_is_silo = Bitset::new(n_tiles);
        let mut tile_unsupplied = Bitset::new(n_tiles);
        let mut nation_misc_bonus = vec![0.0f32; board.nation_ids.len()];

        if !board.campaign_enabled {
            return Self {
                tile_bonus,
                tile_income,
                tile_is_ammo_camp,
                tile_is_silo,
                tile_unsupplied,
                nation_misc_bonus,
            };
        }

        for ti in 0..n_tiles {
            let tid = &board.ids()[ti];
            if unsupplied.contains(tid) {
                tile_unsupplied.set(ti);
            }
            if let Some(s) = game.campaign.settlements.get(tid) {
                let (b, inc) = match s.tier {
                    SettlementTier::Town => (1.0, 2.0),
                    SettlementTier::City => (2.2, 4.0),
                    SettlementTier::Metropolis => (3.6, 7.0),
                };
                tile_bonus[ti] += b;
                tile_income[ti] += inc;
            }
            if let Some(b) = game.campaign.buildings.get(tid) {
                let level_mult = 1.0 + 0.25 * f32::from(b.level.saturating_sub(1));
                let base = if b.damaged { 0.4 } else { 1.4 };
                tile_bonus[ti] += base * level_mult;
                if !b.damaged {
                    match b.kind {
                        BuildingKind::Factory => {
                            tile_income[ti] += 5.0 * f32::from(b.level.max(1));
                        }
                        BuildingKind::AmmoCamp => tile_is_ammo_camp.set(ti),
                        BuildingKind::ResearchCenter if b.level >= 3 => tile_is_silo.set(ti),
                        _ => {}
                    }
                }
            }
        }
        for (ni, nid) in board.nation_ids.iter().enumerate() {
            if let Some(econ) = game.campaign.economy.get(nid) {
                let mut m = 0.0f32;
                if econ.ammo == 0 {
                    m -= 1.2;
                }
                let tech_sum = econ.tech.military + econ.tech.industry + econ.tech.defense;
                m += f32::from(tech_sum) * 0.55;
                nation_misc_bonus[ni] = m;
            }
        }

        Self {
            tile_bonus,
            tile_income,
            tile_is_ammo_camp,
            tile_is_silo,
            tile_unsupplied,
            nation_misc_bonus,
        }
    }
}

/// Immutable integer-indexed map topology built once per map and shared via `Arc`.
#[derive(Clone, Debug)]
pub struct FastTopology {
    pub ids: Vec<String>,
    pub id_to_idx: HashMap<String, usize>,
    pub adj: Vec<Vec<usize>>,
    pub map_hash: u64,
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
        let mut map_hash = 0xcbf2_9ce4_8422_2325u64;
        for (i, id) in ids.iter().enumerate() {
            map_hash = mix_hash(map_hash, fnv1a_bytes(id.as_bytes()));
            if let Some(nbs) = adjacency.neighbors(id) {
                let mut nb_idxs: Vec<usize> = nbs
                    .iter()
                    .filter_map(|nb| id_to_idx.get(nb).copied())
                    .collect();
                nb_idxs.sort_unstable();
                nb_idxs.dedup();
                for &j in &nb_idxs {
                    map_hash = mix_hash(map_hash, ((i as u64) << 32) ^ (j as u64));
                }
                adj[i] = nb_idxs;
            }
        }
        Self {
            ids,
            id_to_idx,
            adj,
            map_hash,
        }
    }
}

/// Compact integer-indexed board representation sharing immutable `Arc<FastTopology>`
/// and maintaining incremental O(degree) `EvalState`.
#[derive(Clone, Debug)]
pub struct FastBoard {
    pub topology: Arc<FastTopology>,
    /// Owner nation index (`0..nation_ids.len()`), or `None` if unclaimed.
    pub owner: Vec<Option<usize>>,
    pub is_capital: Vec<bool>,
    pub nation_ids: Vec<String>,
    /// Symmetric mutual-alliance matrix (`alliances[a][b]` true iff `a` and `b` are allies).
    pub alliances: Vec<Vec<bool>>,
    pub mode: GameMode,
    pub constants: GameConstants,
    pub campaign_enabled: bool,
    pub alliances_enabled: bool,
    pub rules_hash: u64,
    pub hash: u64,
    pub eval_state: EvalState,
}

impl FastBoard {
    /// Copies another board into this allocation, reusing existing `Vec` capacities.
    pub fn copy_from(&mut self, other: &FastBoard) {
        self.topology = Arc::clone(&other.topology);
        self.owner.clear();
        self.owner.extend_from_slice(&other.owner);
        self.is_capital.clear();
        self.is_capital.extend_from_slice(&other.is_capital);
        self.nation_ids.clear();
        self.nation_ids.extend_from_slice(&other.nation_ids);
        self.alliances.truncate(other.alliances.len());
        self.alliances.resize_with(other.alliances.len(), Vec::new);
        for (dst, src) in self.alliances.iter_mut().zip(other.alliances.iter()) {
            dst.clear();
            dst.extend_from_slice(src);
        }
        self.mode = other.mode;
        self.constants = other.constants;
        self.campaign_enabled = other.campaign_enabled;
        self.alliances_enabled = other.alliances_enabled;
        self.rules_hash = other.rules_hash;
        self.hash = other.hash;
        self.eval_state.copy_from(&other.eval_state);
    }

    pub fn from_game(game: &Game, adjacency: &AdjacencyTable) -> Self {
        let topo = Arc::new(FastTopology::from_adjacency(adjacency));
        Self::from_game_with_arc(game, topo)
    }

    pub fn from_game_with_topology(game: &Game, topo: &FastTopology) -> Self {
        Self::from_game_with_arc(game, Arc::new(topo.clone()))
    }

    /// Zero-copy constructor reusing a caller-owned `Arc<FastTopology>` (no map cloning).
    pub fn from_game_with_arc(game: &Game, topology: Arc<FastTopology>) -> Self {
        let nation_ids: Vec<String> = game
            .nations
            .iter()
            .map(|n| n.identifier.id.clone())
            .collect();
        let n_nations = nation_ids.len();
        let mut nation_idx = HashMap::with_capacity(n_nations);
        for (ni, nid) in nation_ids.iter().enumerate() {
            nation_idx.insert(nid.as_str(), ni);
        }

        let n_tiles = topology.ids.len();
        let mut owner = vec![None; n_tiles];
        let mut is_capital = vec![false; n_tiles];
        for c in &game.claims {
            if let (Some(&ti), Some(&ni)) = (
                topology.id_to_idx.get(&c.territory.identity.raw_value),
                nation_idx.get(c.identifier.id.as_str()),
            ) {
                owner[ti] = Some(ni);
                is_capital[ti] = c.territory.territory_type == TerritoryType::Capital;
            }
        }

        let alliances_enabled = game.is_feature_enabled(Feature::Alliances);
        let mut alliances = vec![vec![false; n_nations]; n_nations];
        if alliances_enabled {
            for i in 0..n_nations {
                for j in (i + 1)..n_nations {
                    if game.alliance_status(&nation_ids[i], &nation_ids[j])
                        == AllianceStatus::Complete
                    {
                        alliances[i][j] = true;
                        alliances[j][i] = true;
                    }
                }
            }
        }

        let campaign_enabled = game.is_feature_enabled(Feature::Campaign);
        let rules_hash = compute_rules_hash(
            game.mode,
            game.constants,
            campaign_enabled,
            alliances_enabled,
            &alliances,
        );

        let dummy_state = EvalState {
            territory_count: Vec::new(),
            interior_count: Vec::new(),
            frontier_count: Vec::new(),
            exposed_cap_edges: Vec::new(),
            unclaimed_count: 0,
        };
        let mut board = Self {
            topology,
            owner,
            is_capital,
            nation_ids,
            alliances,
            mode: game.mode,
            constants: game.constants,
            campaign_enabled,
            alliances_enabled,
            rules_hash,
            hash: 0,
            eval_state: dummy_state,
        };
        board.hash = board.compute_zobrist();
        board.eval_state = EvalState::recompute(&board);
        board
    }

    #[inline]
    pub fn num_tiles(&self) -> usize {
        self.topology.ids.len()
    }

    #[inline]
    pub fn ids(&self) -> &[String] {
        &self.topology.ids
    }

    #[inline]
    pub fn id_to_idx(&self) -> &HashMap<String, usize> {
        &self.topology.id_to_idx
    }

    #[inline]
    pub fn adj(&self, ti: usize) -> &[usize] {
        &self.topology.adj[ti]
    }

    #[inline]
    pub fn eval_key(&self, perspective: usize) -> EvalKey {
        EvalKey {
            position_hash: self.hash,
            map_hash: self.topology.map_hash,
            rules_hash: self.rules_hash,
            perspective: perspective.min(u16::MAX as usize) as u16,
            evaluator_version: EVALUATOR_VERSION,
        }
    }

    #[inline]
    pub fn are_allied(&self, a: usize, b: usize) -> bool {
        self.alliances_enabled
            && a < self.alliances.len()
            && b < self.alliances[a].len()
            && self.alliances[a][b]
    }

    pub fn nation_index(&self, nation_id: &str) -> Option<usize> {
        self.nation_ids.iter().position(|n| n == nation_id)
    }

    #[inline]
    pub fn territory_count(&self, nation_idx: usize) -> usize {
        self.eval_state
            .territory_count
            .get(nation_idx)
            .copied()
            .unwrap_or(0) as usize
    }

    #[inline]
    pub fn unclaimed_count(&self) -> usize {
        self.eval_state.unclaimed_count as usize
    }

    /// Game phase scalar in `[0.0, 1.0]`: `0.0` = opening (all free), `1.0` = endgame (no free).
    pub fn phase_progress(&self) -> f32 {
        let total = self.num_tiles();
        if total == 0 {
            return 1.0;
        }
        let claimed = total.saturating_sub(self.unclaimed_count());
        (claimed as f32 / total as f32).clamp(0.0, 1.0)
    }

    /// Legal claim allowance matching `risk-core` rules (including Brawl 1-claim cap).
    pub fn claim_allowance(&self, nation_idx: usize) -> usize {
        let owned = self.territory_count(nation_idx);
        if owned == 0 {
            return 0;
        }
        if self.mode == GameMode::Brawl && self.unclaimed_count() > 0 {
            return 1;
        }
        let threshold = self.constants.claim_increase_threshold.max(1) as usize;
        self.constants.initial_claim_amount as usize + (owned / threshold)
    }

    /// Allied Right of Passage reach bitset (zero heap allocs for maps <= 320 tiles).
    pub fn friendly_reach_bitset(&self, nation_idx: usize) -> Bitset {
        let n = self.num_tiles();
        let mut mask = Bitset::new(n);
        let mut queue = VecDeque::new();
        for (ti, &o) in self.owner.iter().enumerate().take(n) {
            if o == Some(nation_idx) {
                mask.set(ti);
                queue.push_back(ti);
            }
        }
        if !self.alliances_enabled {
            return mask;
        }
        while let Some(cur) = queue.pop_front() {
            for &nb in self.adj(cur) {
                if !mask.contains(nb) {
                    if let Some(o) = self.owner[nb] {
                        if self.are_allied(nation_idx, o) {
                            mask.set(nb);
                            queue.push_back(nb);
                        }
                    }
                }
            }
        }
        mask
    }

    /// Legacy `Vec<bool>` wrapper around `friendly_reach_bitset`.
    pub fn friendly_reach_mask(&self, nation_idx: usize) -> Vec<bool> {
        let bs = self.friendly_reach_bitset(nation_idx);
        (0..self.num_tiles()).map(|i| bs.contains(i)).collect()
    }

    /// Legal frontier targets for `nation_idx`: excludes owned and allied tiles,
    /// using stack-allocated `Bitset` for maps <= 320 tiles.
    pub fn legal_frontier(&self, nation_idx: usize) -> Vec<usize> {
        let mut out = Vec::new();
        self.fill_legal_frontier(nation_idx, &mut out);
        out
    }

    /// Reusable-buffer variant of [`Self::legal_frontier`] for search workspaces.
    pub fn fill_legal_frontier(&self, nation_idx: usize, out: &mut Vec<usize>) {
        out.clear();
        let n = self.num_tiles();
        let passable = self.friendly_reach_bitset(nation_idx);
        let mut seen = Bitset::new(n);
        for ti in 0..n {
            if !passable.contains(ti) {
                continue;
            }
            for &nb in self.adj(ti) {
                if seen.contains(nb) {
                    continue;
                }
                match self.owner[nb] {
                    Some(o) if o == nation_idx || self.are_allied(nation_idx, o) => continue,
                    _ => {
                        seen.set(nb);
                        out.push(nb);
                    }
                }
            }
        }
    }

    /// Returns whether `ti` is legally claimable right now by `nation_idx`.
    pub fn is_legal_target(&self, nation_idx: usize, ti: usize) -> bool {
        if ti >= self.num_tiles() {
            return false;
        }
        if let Some(o) = self.owner[ti] {
            if o == nation_idx || self.are_allied(nation_idx, o) {
                return false;
            }
        }
        let passable = self.friendly_reach_bitset(nation_idx);
        self.adj(ti).iter().any(|&nb| passable.contains(nb))
    }

    #[inline]
    fn zobrist_entry(ti: usize, owner: Option<usize>, is_cap: bool) -> u64 {
        let tag = match owner {
            Some(ni) => ((ni as u64) + 1) << 1 | u64::from(is_cap),
            None => 0,
        };
        splitmix64((ti as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ tag)
    }

    /// Helper computing a tile's local contribution to `EvalState`.
    #[inline]
    fn tile_local_stats(&self, ti: usize) -> (Option<usize>, bool, u16) {
        let Some(ni) = self.owner[ti] else {
            return (None, false, 0);
        };
        let mut enemy_nbs = 0u16;
        for &nb in self.adj(ti) {
            if let Some(other) = self.owner[nb] {
                if other != ni && !self.are_allied(ni, other) {
                    enemy_nbs += 1;
                }
            }
        }
        (Some(ni), self.is_capital[ti], enemy_nbs)
    }

    #[inline]
    fn adjust_eval_tile(&mut self, ti: usize, sign: i32) {
        let (owner, is_cap, enemy_nbs) = self.tile_local_stats(ti);
        match owner {
            None => {
                if sign > 0 {
                    self.eval_state.unclaimed_count += 1;
                } else {
                    self.eval_state.unclaimed_count -= 1;
                }
            }
            Some(ni) => {
                if sign > 0 {
                    self.eval_state.territory_count[ni] += 1;
                    if enemy_nbs > 0 {
                        self.eval_state.frontier_count[ni] += 1;
                        if is_cap {
                            self.eval_state.exposed_cap_edges[ni] += enemy_nbs;
                        }
                    } else {
                        self.eval_state.interior_count[ni] += 1;
                    }
                } else {
                    self.eval_state.territory_count[ni] -= 1;
                    if enemy_nbs > 0 {
                        self.eval_state.frontier_count[ni] -= 1;
                        if is_cap {
                            self.eval_state.exposed_cap_edges[ni] -= enemy_nbs;
                        }
                    } else {
                        self.eval_state.interior_count[ni] -= 1;
                    }
                }
            }
        }
    }

    /// Applies an ownership change in place, updating both `self.hash` in O(1) and
    /// `self.eval_state` in O(degree). Returns `(previous_owner, previous_is_capital)`.
    pub fn apply_claim(
        &mut self,
        ti: usize,
        new_owner: Option<usize>,
        new_is_cap: bool,
    ) -> (Option<usize>, bool) {
        let prev = (self.owner[ti], self.is_capital[ti]);
        if prev == (new_owner, new_is_cap) {
            return prev;
        }
        // Subtract old local stats for `ti` and all neighbors.
        self.adjust_eval_tile(ti, -1);
        for k in 0..self.topology.adj[ti].len() {
            let nb = self.topology.adj[ti][k];
            self.adjust_eval_tile(nb, -1);
        }

        // Update owner, capital flag, and Zobrist hash in O(1).
        self.hash ^= Self::zobrist_entry(ti, prev.0, prev.1);
        self.owner[ti] = new_owner;
        self.is_capital[ti] = new_is_cap;
        self.hash ^= Self::zobrist_entry(ti, new_owner, new_is_cap);

        // Add new local stats for `ti` and all neighbors.
        self.adjust_eval_tile(ti, 1);
        for k in 0..self.topology.adj[ti].len() {
            let nb = self.topology.adj[ti][k];
            self.adjust_eval_tile(nb, 1);
        }
        prev
    }

    /// Applies a capture following game-mode capital rules (Regicide eliminates the defender
    /// on capital loss; Conquest/Blitzkrieg relocate or drop the capital flag), pushing every
    /// mutation onto `undo_stack` for exact rollback.
    pub fn apply_capture_with_rules(
        &mut self,
        ti: usize,
        attacker_idx: usize,
        undo_stack: &mut Vec<(usize, Option<usize>, bool)>,
    ) {
        let defender = self.owner[ti];
        let was_cap = self.is_capital[ti];
        let prev = self.apply_claim(ti, Some(attacker_idx), false);
        undo_stack.push((ti, prev.0, prev.1));

        if let Some(def_idx) = defender {
            if was_cap && self.mode == GameMode::Regicide {
                for idx in 0..self.num_tiles() {
                    if self.owner[idx] == Some(def_idx) {
                        let p = self.apply_claim(idx, None, false);
                        undo_stack.push((idx, p.0, p.1));
                    }
                }
            } else if was_cap {
                let has_other_cap = (0..self.num_tiles())
                    .any(|idx| self.owner[idx] == Some(def_idx) && self.is_capital[idx]);
                if !has_other_cap {
                    if let Some(new_cap) =
                        (0..self.num_tiles()).find(|&idx| self.owner[idx] == Some(def_idx))
                    {
                        let p = self.apply_claim(new_cap, Some(def_idx), true);
                        undo_stack.push((new_cap, p.0, p.1));
                    }
                }
            }
        }
    }

    /// Undoes an in-place claim made by `apply_claim`, restoring `self.hash` and `self.eval_state`.
    #[inline]
    pub fn undo_claim(&mut self, ti: usize, prev_owner: Option<usize>, prev_is_cap: bool) {
        let _ = self.apply_claim(ti, prev_owner, prev_is_cap);
    }

    /// Undoes all mutations recorded since `mark` in exact reverse order.
    #[inline]
    pub fn rollback_to(&mut self, undo_stack: &mut Vec<(usize, Option<usize>, bool)>, mark: usize) {
        while undo_stack.len() > mark {
            if let Some((ti, prev_owner, prev_cap)) = undo_stack.pop() {
                self.undo_claim(ti, prev_owner, prev_cap);
            }
        }
    }

    /// Stockfish-style quiescence trigger: true when the position is tactically volatile.
    pub fn is_tactical_position(&self, game: &Game) -> bool {
        if self.campaign_enabled
            && game
                .campaign
                .buildings
                .values()
                .any(|b| !b.damaged && b.kind == BuildingKind::ResearchCenter && b.level >= 3)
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

    /// O(1) read of non-allied enemy tiles touching `nation_idx`'s capital(s).
    #[inline]
    pub fn capital_enemy_neighbors(&self, nation_idx: usize) -> usize {
        self.eval_state
            .exposed_cap_edges
            .get(nation_idx)
            .copied()
            .unwrap_or(0) as usize
    }

    /// Counts connected components of `nation_idx`'s territories in O(V + E) using `Bitset`.
    pub fn connected_components(&self, nation_idx: usize) -> usize {
        let n = self.num_tiles();
        let mut visited = Bitset::new(n);
        let mut queue = VecDeque::new();
        let mut comps = 0usize;
        for start in 0..n {
            if self.owner[start] != Some(nation_idx) || visited.contains(start) {
                continue;
            }
            comps += 1;
            visited.set(start);
            queue.push_back(start);
            while let Some(cur) = queue.pop_front() {
                for &nb in self.adj(cur) {
                    if self.owner[nb] == Some(nation_idx) && !visited.contains(nb) {
                        visited.set(nb);
                        queue.push_back(nb);
                    }
                }
            }
        }
        comps
    }

    /// Tarjan's articulation-point algorithm in O(V + E): marks territories owned by `nation_idx`
    /// whose loss would split a connected component (supply bottlenecks / choke tiles).
    pub fn articulation_points(&self, nation_idx: usize) -> Vec<bool> {
        let n = self.num_tiles();
        let mut disc = vec![0u32; n];
        let mut low = vec![0u32; n];
        let mut parent = vec![usize::MAX; n];
        let mut is_ap = vec![false; n];
        let mut timer = 0u32;

        for root in 0..n {
            if self.owner[root] != Some(nation_idx) || disc[root] != 0 {
                continue;
            }
            timer += 1;
            disc[root] = timer;
            low[root] = timer;
            let mut root_children = 0usize;
            let mut stack: Vec<(usize, usize)> = vec![(root, 0)];

            while let Some((u, next_idx)) = stack.last_mut() {
                let u_val = *u;
                let nbs = self.adj(u_val);
                if *next_idx < nbs.len() {
                    let v = nbs[*next_idx];
                    *next_idx += 1;
                    if self.owner[v] != Some(nation_idx) {
                        continue;
                    }
                    if disc[v] == 0 {
                        parent[v] = u_val;
                        if u_val == root {
                            root_children += 1;
                        }
                        timer += 1;
                        disc[v] = timer;
                        low[v] = timer;
                        stack.push((v, 0));
                    } else if v != parent[u_val] {
                        low[u_val] = low[u_val].min(disc[v]);
                    }
                } else {
                    stack.pop();
                    let p = parent[u_val];
                    if p != usize::MAX {
                        low[p] = low[p].min(low[u_val]);
                        if p != root && low[u_val] >= disc[p] {
                            is_ap[p] = true;
                        }
                    }
                }
            }
            if root_children > 1 {
                is_ap[root] = true;
            }
        }
        is_ap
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
        let n = self.num_tiles();
        let mut visited = Bitset::new(n);
        let mut queue = VecDeque::new();
        let mut owned_other = 0usize;
        for ti in 0..n {
            if ti == target_idx || self.owner[ti] != Some(defender_idx) {
                continue;
            }
            owned_other += 1;
            if self.is_capital[ti] {
                visited.set(ti);
                queue.push_back(ti);
            }
        }
        if queue.is_empty() || owned_other == 0 {
            return 0;
        }
        let mut reached = queue.len();
        while let Some(cur) = queue.pop_front() {
            for &nb in self.adj(cur) {
                if nb != target_idx && self.owner[nb] == Some(defender_idx) && !visited.contains(nb)
                {
                    visited.set(nb);
                    reached += 1;
                    queue.push_back(nb);
                }
            }
        }
        owned_other.saturating_sub(reached)
    }

    /// Estimates how many enemy tiles would be immediately **annexed by `attacker_idx`**
    /// (cut off from defender's capital with `attacker_idx` holding majority borders)
    /// under `GameMode::Blitzkrieg` if `target_idx` is captured.
    pub fn blitzkrieg_pocket_gain(&self, attacker_idx: usize, target_idx: usize) -> usize {
        let Some(defender_idx) = self.owner[target_idx] else {
            return 0;
        };
        if defender_idx == attacker_idx || self.is_capital[target_idx] {
            return 0;
        }
        let n = self.num_tiles();
        let mut visited = Bitset::new(n);
        let mut queue = VecDeque::new();
        for ti in 0..n {
            if ti != target_idx && self.owner[ti] == Some(defender_idx) && self.is_capital[ti] {
                visited.set(ti);
                queue.push_back(ti);
            }
        }
        if queue.is_empty() {
            return 0;
        }
        while let Some(cur) = queue.pop_front() {
            for &nb in self.adj(cur) {
                if nb != target_idx && self.owner[nb] == Some(defender_idx) && !visited.contains(nb)
                {
                    visited.set(nb);
                    queue.push_back(nb);
                }
            }
        }
        let mut annexed = 0usize;
        for ti in 0..n {
            if ti == target_idx || self.owner[ti] != Some(defender_idx) || visited.contains(ti) {
                continue;
            }
            // Count border control around this cut-off tile (treating `target_idx` as attacker's).
            let mut atk_borders = 0usize;
            let mut max_other = 0usize;
            let mut other_counts = [0u8; 16];
            for &nb in self.adj(ti) {
                let eff_owner = if nb == target_idx {
                    Some(attacker_idx)
                } else {
                    self.owner[nb]
                };
                match eff_owner {
                    Some(o) if o == attacker_idx => atk_borders += 1,
                    Some(o) if o != defender_idx && o < other_counts.len() => {
                        other_counts[o] += 1;
                        if other_counts[o] as usize > max_other {
                            max_other = other_counts[o] as usize;
                        }
                    }
                    _ => {}
                }
            }
            if atk_borders > max_other {
                annexed += 1;
            }
        }
        annexed
    }

    pub fn compute_zobrist(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for (ti, &o) in self.owner.iter().enumerate() {
            h ^= Self::zobrist_entry(ti, o, self.is_capital[ti]);
        }
        h
    }

    pub fn unsupplied_tiles(&self, game: &Game, adjacency: &AdjacencyTable) -> BTreeSet<String> {
        if !self.campaign_enabled {
            return BTreeSet::new();
        }
        let mut out = BTreeSet::new();
        for nid in &self.nation_ids {
            let allies: BTreeSet<String> = if self.alliances_enabled {
                game.allied_nation_ids(nid).into_iter().collect()
            } else {
                BTreeSet::new()
            };
            let status = compute_supply_status_with_allies(
                nid,
                &game.claims,
                adjacency,
                Some(&game.campaign),
                &allies,
            );
            out.extend(status.unsupplied);
        }
        out
    }

    /// Computes exact capture probability for `nation_idx` attacking `target_idx`.
    /// Returns `0.0` for owned or allied targets and `1.0` for unclaimed or Blitzkrieg targets.
    pub fn attack_win_prob(&self, nation_idx: usize, target_idx: usize) -> f64 {
        let Some(defender_idx) = self.owner[target_idx] else {
            return 1.0;
        };
        if defender_idx == nation_idx || self.are_allied(nation_idx, defender_idx) {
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
        for &nb in self.adj(target_idx) {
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

    /// Campaign-aware exact capture probability (public state only; never reads hidden spy ops).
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
        if defender_idx == nation_idx || self.are_allied(nation_idx, defender_idx) {
            return 0.0;
        }
        if self.mode == GameMode::Blitzkrieg {
            return 1.0;
        }
        if !self.campaign_enabled {
            return self.attack_win_prob(nation_idx, target_idx);
        }

        let def_cap = self.is_capital[target_idx];
        let target_tid = &self.ids()[target_idx];
        let mut atk_dice = 1u32;
        let mut def_dice = 1u32;
        let mut atk_sides = 8u32;
        let mut def_sides = 6u32;

        if unsupplied.contains(target_tid) {
            def_sides = def_sides.saturating_sub(1).max(4);
        }
        if let Some(s) = game.campaign.settlements.get(target_tid) {
            def_sides += match s.tier {
                SettlementTier::Town => 0,
                SettlementTier::City => 1,
                SettlementTier::Metropolis => 2,
            };
        }
        if let Some(b) = game.campaign.buildings.get(target_tid) {
            if !b.damaged && b.kind == BuildingKind::Fort {
                def_sides += 2;
            }
        }

        let mut any_unsupplied_atk = false;
        let mut has_cmd_post = false;
        for &nb in self.adj(target_idx) {
            let nb_tid = &self.ids()[nb];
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
                        if !b.damaged && b.kind == BuildingKind::CommandPost {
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
                        if !b.damaged && b.kind == BuildingKind::Fort {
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

    /// Expected enemy counter-attack value against `nation_idx`. Runs in `O(edges)`.
    pub fn counter_threat_penalty(
        &self,
        game: Option<&Game>,
        nation_idx: usize,
        unsupplied: &BTreeSet<String>,
    ) -> f32 {
        let mut total_threat = 0.0f32;
        for ti in 0..self.num_tiles() {
            if self.owner[ti] != Some(nation_idx) {
                continue;
            }
            let mut best_enemy_prob = 0.0f64;
            for &nb in self.adj(ti) {
                if let Some(enemy_idx) = self.owner[nb] {
                    if enemy_idx != nation_idx && !self.are_allied(nation_idx, enemy_idx) {
                        let p = match game {
                            Some(g) => self.attack_win_prob_with_game(g, enemy_idx, ti, unsupplied),
                            None => self.attack_win_prob(enemy_idx, ti),
                        };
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
            if let Some(g) = game {
                if self.campaign_enabled {
                    let tid = &self.ids()[ti];
                    if let Some(s) = g.campaign.settlements.get(tid) {
                        tile_value += match s.tier {
                            SettlementTier::Town => 0.6,
                            SettlementTier::City => 1.3,
                            SettlementTier::Metropolis => 2.2,
                        };
                    }
                    if let Some(b) = g.campaign.buildings.get(tid) {
                        if !b.damaged {
                            tile_value += match b.kind {
                                BuildingKind::ResearchCenter if b.level >= 3 => 3.0,
                                BuildingKind::Airport => 1.6,
                                BuildingKind::Factory => 1.1,
                                _ => 0.7,
                            };
                        }
                    }
                }
            }
            total_threat += tile_value * best_enemy_prob as f32;
        }
        total_threat
    }
}

fn compute_rules_hash(
    mode: GameMode,
    constants: GameConstants,
    campaign_enabled: bool,
    alliances_enabled: bool,
    alliances: &[Vec<bool>],
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mode_tag = match mode {
        GameMode::Conquest => 1u64,
        GameMode::Regicide => 2,
        GameMode::Brawl => 3,
        GameMode::Blitzkrieg => 4,
    };
    h = mix_hash(h, mode_tag);
    h = mix_hash(h, constants.initial_claim_amount as u64);
    h = mix_hash(h, constants.claim_increase_threshold as u64);
    h = mix_hash(h, constants.capital_attack_bonus as u64);
    h = mix_hash(h, constants.capital_defense_bonus as u64);
    h = mix_hash(
        h,
        u64::from(campaign_enabled) | (u64::from(alliances_enabled) << 1),
    );
    for (i, row) in alliances.iter().enumerate() {
        for (j, &allied) in row.iter().enumerate().skip(i + 1) {
            if allied {
                h = mix_hash(h, ((i as u64) << 16) ^ (j as u64) ^ 0xA11E);
            }
        }
    }
    h
}

#[inline]
fn mix_hash(acc: u64, val: u64) -> u64 {
    acc.rotate_left(13) ^ splitmix64(val)
}

#[inline]
fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[inline]
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
