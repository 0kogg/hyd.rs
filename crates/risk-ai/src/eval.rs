use std::collections::BTreeSet;

use risk_core::{BuildingKind, Game, GameMode, SettlementTier};
use risk_map::AdjacencyTable;

use crate::board::FastBoard;

/// Tunable linear evaluation weights (optimized offline via `risk-ai tune`).
#[derive(Clone, Copy, Debug)]
pub struct EvalWeights {
    pub territory: f32,
    pub claims_per_turn: f32,
    pub claim_breakpoint: f32,
    pub interior: f32,
    pub frontier: f32,
    pub growth_reach: f32,
    pub component_penalty: f32,
    pub supply_penalty: f32,
    pub counter_threat: f32,
    pub campaign_income: f32,
}

impl Default for EvalWeights {
    fn default() -> Self {
        Self {
            territory: 1.0,
            claims_per_turn: 0.75,
            claim_breakpoint: 2.0,
            interior: 0.45,
            frontier: 0.12,
            growth_reach: 0.25,
            component_penalty: 0.65,
            supply_penalty: 1.5,
            counter_threat: 0.35,
            campaign_income: 0.22,
        }
    }
}

/// Result of a Riskgine v5 static + counter-threat evaluation across all surviving nations.
#[derive(Clone, Debug)]
pub struct EvalResult {
    /// Raw heuristic score per nation (indexed matching `board.nation_ids`).
    pub scores: Vec<f32>,
    /// Map-scale softmax **estimated** win chances summing to 1.0 (zero for eliminated nations).
    pub win_probs: Vec<f32>,
}

impl EvalResult {
    pub fn score_for(&self, board: &FastBoard, nation_id: &str) -> f32 {
        board
            .nation_index(nation_id)
            .and_then(|i| self.scores.get(i))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn win_prob_for(&self, board: &FastBoard, nation_id: &str) -> f32 {
        board
            .nation_index(nation_id)
            .and_then(|i| self.win_probs.get(i))
            .copied()
            .unwrap_or(0.0)
    }
}

/// Smoothly interpolates phase multipliers between opening (`p = 0.0`) and endgame (`p = 1.0`).
#[derive(Clone, Copy, Debug)]
struct PhaseMultipliers {
    expansion: f32,
    claims: f32,
    capital_security: f32,
    border_efficiency: f32,
    elimination: f32,
}

fn phase_multipliers(progress: f32) -> PhaseMultipliers {
    let p = progress.clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let mid_t = (p * 2.0).min(1.0);
    let end_t = ((p - 0.5) * 2.0).clamp(0.0, 1.0);
    if p <= 0.5 {
        PhaseMultipliers {
            expansion: lerp(1.6, 1.0, mid_t),
            claims: lerp(1.2, 1.15, mid_t),
            capital_security: lerp(0.85, 1.1, mid_t),
            border_efficiency: lerp(0.7, 1.05, mid_t),
            elimination: lerp(0.7, 1.15, mid_t),
        }
    } else {
        PhaseMultipliers {
            expansion: lerp(1.0, 0.35, end_t),
            claims: lerp(1.15, 0.85, end_t),
            capital_security: lerp(1.1, 1.65, end_t),
            border_efficiency: lerp(1.05, 1.35, end_t),
            elimination: lerp(1.15, 1.8, end_t),
        }
    }
}

/// Unified core positional scorer shared by BOTH `evaluate_fast_board` (rollouts) and
/// `evaluate_board_with_weights` (full static eval), eliminating fast/full disagreement.
pub fn score_nation_core(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    let n_tiles = board.num_tiles();
    let threshold = board.constants.claim_increase_threshold.max(1) as f32;
    let pm = phase_multipliers(board.phase_progress());

    let mut owned = 0usize;
    let mut interior = 0usize;
    let mut frontier = 0usize;
    let mut exposed_cap_penalty = 0.0f32;
    let mut unsupplied_cnt = 0usize;
    let mut unique_free_seen = vec![false; n_tiles];
    let mut unique_free_count = 0usize;

    for ti in 0..n_tiles {
        if board.owner[ti] != Some(nation_idx) {
            continue;
        }
        owned += 1;
        let mut touches_enemy = false;
        let mut enemy_neighbors = 0usize;
        for &nb in board.adj(ti) {
            match board.owner[nb] {
                Some(other) if other != nation_idx && !board.are_allied(nation_idx, other) => {
                    touches_enemy = true;
                    enemy_neighbors += 1;
                }
                None if !unique_free_seen[nb] => {
                    unique_free_seen[nb] = true;
                    unique_free_count += 1;
                }
                _ => {}
            }
        }
        if touches_enemy {
            frontier += 1;
        } else {
            interior += 1;
        }
        if board.is_capital[ti] && touches_enemy {
            let base = if board.mode == GameMode::Regicide {
                6.5
            } else {
                1.0
            };
            exposed_cap_penalty += base * enemy_neighbors as f32 * pm.capital_security;
        }
        if board.campaign_enabled && !unsupplied.is_empty() && unsupplied.contains(&board.ids()[ti])
        {
            unsupplied_cnt += 1;
        }
    }

    if owned == 0 {
        return -100.0;
    }

    let owned_f = owned as f32;
    let claims_now = board.claim_allowance(nation_idx) as f32;
    let claim_bonus = claims_now * weights.claims_per_turn * pm.claims
        + (owned_f / threshold).fract() * weights.claim_breakpoint * 0.35 * pm.claims;

    let shape_bonus = ((interior as f32 * weights.interior) - (frontier as f32 * weights.frontier))
        * pm.border_efficiency;
    let expansion_bonus = (unique_free_count as f32 * weights.growth_reach).min(3.5) * pm.expansion;

    let comps = board.connected_components(nation_idx);
    let comp_penalty = if comps > 1 {
        ((comps - 1) as f32 * weights.component_penalty).min(3.5)
    } else {
        0.0
    };

    // Relative standing against the strongest rival (rewards closing the gap or knocking out rivals).
    let mut alive_enemies = 0usize;
    let mut max_enemy_tiles = 0usize;
    for ei in 0..board.nation_ids.len() {
        if ei == nation_idx || board.are_allied(nation_idx, ei) {
            continue;
        }
        let ec = board.territory_count(ei);
        if ec > 0 {
            alive_enemies += 1;
            if ec > max_enemy_tiles {
                max_enemy_tiles = ec;
            }
        }
    }
    let rival_bonus = if alive_enemies == 0 {
        15.0 * pm.elimination
    } else {
        let ratio = (owned_f - max_enemy_tiles as f32) / n_tiles.max(1) as f32;
        ratio * 3.0 * pm.elimination
    };

    let supply_weight = if board.mode == GameMode::Blitzkrieg {
        weights.supply_penalty * 1.75
    } else {
        weights.supply_penalty
    };
    let supply_penalty = unsupplied_cnt as f32 * supply_weight;
    let counter_threat = board.counter_threat_penalty(game, nation_idx, unsupplied)
        * weights.counter_threat
        * pm.capital_security.min(1.3);

    let mut camp_bonus = 0.0f32;
    if let Some(g) = game {
        if board.campaign_enabled {
            let mut visible_income = 0.0f32;
            let mut ammo_camps = 0usize;
            let mut silos = 0usize;
            for ti in 0..n_tiles {
                if board.owner[ti] != Some(nation_idx) {
                    continue;
                }
                let tid = &board.ids()[ti];
                if let Some(s) = g.campaign.settlements.get(tid) {
                    camp_bonus += match s.tier {
                        SettlementTier::Town => {
                            visible_income += 2.0;
                            1.0
                        }
                        SettlementTier::City => {
                            visible_income += 4.0;
                            2.2
                        }
                        SettlementTier::Metropolis => {
                            visible_income += 7.0;
                            3.6
                        }
                    };
                }
                if let Some(b) = g.campaign.buildings.get(tid) {
                    let level_mult = 1.0 + 0.25 * f32::from(b.level.saturating_sub(1));
                    let base = if b.damaged { 0.4 } else { 1.4 };
                    camp_bonus += base * level_mult;
                    if !b.damaged {
                        match b.kind {
                            BuildingKind::Factory => {
                                visible_income += 5.0 * f32::from(b.level.max(1))
                            }
                            BuildingKind::AmmoCamp => ammo_camps += 1,
                            BuildingKind::ResearchCenter if b.level >= 3 => silos += 1,
                            _ => {}
                        }
                    }
                }
            }
            camp_bonus += visible_income * weights.campaign_income;
            camp_bonus += ammo_camps as f32 * 0.9;
            camp_bonus += silos as f32 * 3.5;

            if let Some(econ) = g.campaign.economy.get(&board.nation_ids[nation_idx]) {
                if econ.ammo == 0 {
                    camp_bonus -= 1.2;
                }
                let tech_sum = econ.tech.military + econ.tech.industry + econ.tech.defense;
                camp_bonus += f32::from(tech_sum) * 0.55;
            }
        }
    }

    owned_f * weights.territory
        + claim_bonus
        + shape_bonus
        + expansion_bonus
        + rival_bonus
        + camp_bonus
        - comp_penalty
        - exposed_cap_penalty
        - supply_penalty
        - counter_threat
}

/// Evaluates public board state for all nations using default tuned weights.
/// Never reads hidden spy operations or private intel.
pub fn evaluate_board(board: &FastBoard, game: &Game, adjacency: &AdjacencyTable) -> EvalResult {
    evaluate_board_with_weights(board, game, adjacency, &EvalWeights::default())
}

/// Fast clone-free board-only evaluation for MCTS rollouts, using the exact same
/// `score_nation_core` formula as `evaluate_board_with_weights`.
pub fn evaluate_fast_board(board: &FastBoard, weights: &EvalWeights, nation_idx: usize) -> f32 {
    let empty = BTreeSet::new();
    score_nation_core(board, None, &empty, weights, nation_idx)
}

/// Evaluates public board state with explicit `EvalWeights`, including visible Campaign economy,
/// tech pressure, AmmoCamp/ammo status, and live Nuclear Silo pressure.
pub fn evaluate_board_with_weights(
    board: &FastBoard,
    game: &Game,
    adjacency: &AdjacencyTable,
    weights: &EvalWeights,
) -> EvalResult {
    let n = board.nation_ids.len();
    let mut scores = vec![0.0f32; n];
    if n == 0 {
        return EvalResult {
            scores,
            win_probs: Vec::new(),
        };
    }

    let unsupplied = board.unsupplied_tiles(game, adjacency);
    for (ni, score_slot) in scores.iter_mut().enumerate() {
        *score_slot = score_nation_core(board, Some(game), &unsupplied, weights, ni);
    }

    // Map-size-aware softmax producing estimated win chances across surviving nations.
    let scale = (board.num_tiles() as f32 / 20.0).clamp(4.0, 14.0);
    let alive_max = scores
        .iter()
        .copied()
        .filter(|&s| s > -50.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut exps = vec![0.0f32; n];
    let mut sum = 0.0f32;
    if alive_max.is_finite() {
        for (i, &s) in scores.iter().enumerate() {
            if s > -50.0 {
                let e = ((s - alive_max) / scale).exp();
                exps[i] = e;
                sum += e;
            }
        }
    }
    let win_probs = if sum > 0.0 {
        exps.into_iter().map(|e| e / sum).collect()
    } else {
        vec![0.0; n]
    };

    EvalResult { scores, win_probs }
}
