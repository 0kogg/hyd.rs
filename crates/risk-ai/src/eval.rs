use risk_core::{BuildingKind, Game, GameMode, SettlementTier};
use risk_map::AdjacencyTable;

use crate::board::FastBoard;

/// Tunable linear evaluation weights (optimized offline via `risk-ai tune`).
#[derive(Clone, Copy, Debug)]
pub struct EvalWeights {
    pub territory: f32,
    pub claim_breakpoint: f32,
    pub interior: f32,
    pub frontier: f32,
    pub growth_reach: f32,
    pub supply_penalty: f32,
    pub counter_threat: f32,
    pub campaign_income: f32,
}

impl Default for EvalWeights {
    fn default() -> Self {
        Self {
            territory: 1.0,
            claim_breakpoint: 2.4,
            interior: 0.45,
            frontier: 0.10,
            growth_reach: 0.08,
            supply_penalty: 1.5,
            counter_threat: 0.35,
            campaign_income: 0.22,
        }
    }
}

/// Result of a Riskgine v4 static + counter-threat evaluation across all surviving nations.
#[derive(Clone, Debug)]
pub struct EvalResult {
    /// Raw heuristic score per nation (indexed matching `board.nation_ids`).
    pub scores: Vec<f32>,
    /// Map-scale softmax win probabilities summing to 1.0 (zero for eliminated nations).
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

/// Evaluates public board state for all nations using default tuned weights.
/// Never reads hidden spy operations or private intel.
pub fn evaluate_board(board: &FastBoard, game: &Game, adjacency: &AdjacencyTable) -> EvalResult {
    evaluate_board_with_weights(board, game, adjacency, &EvalWeights::default())
}

/// Fast clone-free board-only evaluation for MCTS rollouts (no `Game` clone required).
pub fn evaluate_fast_board(board: &FastBoard, weights: &EvalWeights, nation_idx: usize) -> f32 {
    let threshold = board.constants.claim_increase_threshold.max(1) as f32;
    let mut owned = 0usize;
    let mut interior = 0usize;
    let mut frontier = 0usize;
    let mut exposed_cap_penalty = 0.0f32;
    let mut free_reach = 0usize;

    for (ti, &o) in board.owner.iter().enumerate() {
        if o != Some(nation_idx) {
            continue;
        }
        owned += 1;
        let mut touches_enemy = false;
        let mut enemy_nbs = 0usize;
        for &nb in &board.adj[ti] {
            match board.owner[nb] {
                Some(other) if other != nation_idx => {
                    touches_enemy = true;
                    enemy_nbs += 1;
                }
                None => free_reach += 1,
                _ => {}
            }
        }
        if touches_enemy {
            frontier += 1;
        } else {
            interior += 1;
        }
        if board.is_capital[ti] && touches_enemy {
            exposed_cap_penalty += if board.mode == GameMode::Regicide {
                6.5 * enemy_nbs as f32
            } else {
                1.0 * enemy_nbs as f32
            };
        }
    }
    if owned == 0 {
        return -100.0;
    }
    let owned_f = owned as f32;
    let claim_bonus = (owned_f / threshold).floor() * weights.claim_breakpoint
        + (owned_f / threshold).fract() * 0.6;
    let shape_bonus = (interior as f32 * weights.interior) - (frontier as f32 * weights.frontier);
    let growth_bonus = (free_reach as f32 * weights.growth_reach).min(1.6);
    owned_f * weights.territory + claim_bonus + shape_bonus + growth_bonus - exposed_cap_penalty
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
    let threshold = board.constants.claim_increase_threshold.max(1) as f32;

    for (ni, score_slot) in scores.iter_mut().enumerate() {
        let mut owned = 0usize;
        let mut interior = 0usize;
        let mut frontier = 0usize;
        let mut exposed_cap_penalty = 0.0f32;
        let mut unsupplied_cnt = 0usize;
        let mut free_expansion_reach = 0usize;

        for (ti, &o) in board.owner.iter().enumerate() {
            if o != Some(ni) {
                continue;
            }
            owned += 1;
            let mut touches_enemy = false;
            let mut enemy_neighbors = 0usize;
            for &nb in &board.adj[ti] {
                match board.owner[nb] {
                    Some(other) if other != ni => {
                        touches_enemy = true;
                        enemy_neighbors += 1;
                    }
                    None => {
                        free_expansion_reach += 1;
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
                exposed_cap_penalty += if board.mode == GameMode::Regicide {
                    6.5 * enemy_neighbors as f32
                } else {
                    1.0 * enemy_neighbors as f32
                };
            }
            if !unsupplied.is_empty() && unsupplied.contains(&board.ids[ti]) {
                unsupplied_cnt += 1;
            }
        }

        if owned == 0 {
            *score_slot = -100.0;
            continue;
        }

        let owned_f = owned as f32;
        let claim_bonus = (owned_f / threshold).floor() * weights.claim_breakpoint
            + (owned_f / threshold).fract() * 0.6;
        let shape_bonus =
            (interior as f32 * weights.interior) - (frontier as f32 * weights.frontier);
        let growth_bonus = (free_expansion_reach as f32 * weights.growth_reach).min(1.6);
        let supply_weight = if board.mode == GameMode::Blitzkrieg {
            weights.supply_penalty * 1.75
        } else {
            weights.supply_penalty
        };
        let supply_penalty = unsupplied_cnt as f32 * supply_weight;
        let counter_threat =
            board.counter_threat_penalty(game, ni, &unsupplied) * weights.counter_threat;

        let mut camp_bonus = 0.0f32;
        if board.campaign_enabled {
            let mut visible_income = 0.0f32;
            let mut ammo_camps = 0usize;
            let mut silos = 0usize;
            for (ti, &o) in board.owner.iter().enumerate() {
                if o != Some(ni) {
                    continue;
                }
                let tid = &board.ids[ti];
                if let Some(s) = game.campaign.settlements.get(tid) {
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
                if let Some(b) = game.campaign.buildings.get(tid) {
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

            if let Some(econ) = game.campaign.economy.get(&board.nation_ids[ni]) {
                if econ.ammo == 0 {
                    camp_bonus -= 1.2;
                }
                let tech_sum = econ.tech.military + econ.tech.industry + econ.tech.defense;
                camp_bonus += f32::from(tech_sum) * 0.55;
            }
        }

        *score_slot =
            owned_f * weights.territory + claim_bonus + shape_bonus + growth_bonus + camp_bonus
                - exposed_cap_penalty
                - supply_penalty
                - counter_threat;
    }

    // Map-size-aware softmax so win % is calibrated on both malta (31) and europe (303).
    let scale = (board.ids.len() as f32 / 20.0).clamp(4.0, 14.0);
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
