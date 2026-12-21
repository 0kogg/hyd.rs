use risk_core::{Game, GameMode};
use risk_map::AdjacencyTable;

use crate::board::FastBoard;

/// Result of a Riskgine static evaluation across all surviving nations.
#[derive(Clone, Debug)]
pub struct EvalResult {
    /// Raw heuristic score per nation (indexed matching `board.nation_ids`).
    pub scores: Vec<f32>,
    /// Softmax-normalized win probabilities summing to 1.0 (zero for eliminated nations).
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

/// Evaluates public board state for all nations (standalone modes + public Campaign signals).
/// Never reads hidden spy operations or private intel.
pub fn evaluate_board(board: &FastBoard, game: &Game, adjacency: &AdjacencyTable) -> EvalResult {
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

        for (ti, &o) in board.owner.iter().enumerate() {
            if o != Some(ni) {
                continue;
            }
            owned += 1;
            let mut touches_enemy = false;
            let mut enemy_neighbors = 0usize;
            for &nb in &board.adj[ti] {
                if let Some(other) = board.owner[nb] {
                    if other != ni {
                        touches_enemy = true;
                        enemy_neighbors += 1;
                    }
                }
            }
            if touches_enemy {
                frontier += 1;
            } else {
                interior += 1;
            }
            if board.is_capital[ti] && touches_enemy {
                exposed_cap_penalty += if board.mode == GameMode::Regicide {
                    6.0 * enemy_neighbors as f32
                } else {
                    1.2 * enemy_neighbors as f32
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
        let claim_bonus = (owned_f / threshold).floor() * 2.4;
        let shape_bonus = (interior as f32 * 0.45) - (frontier as f32 * 0.12);
        let supply_penalty = unsupplied_cnt as f32 * 1.4;

        let mut camp_bonus = 0.0f32;
        if board.campaign_enabled {
            // Only count publicly visible map assets (settlements + buildings + rails).
            for (ti, &o) in board.owner.iter().enumerate() {
                if o != Some(ni) {
                    continue;
                }
                let tid = &board.ids[ti];
                if let Some(s) = game.campaign.settlements.get(tid) {
                    camp_bonus += match s.tier {
                        risk_core::SettlementTier::Town => 1.0,
                        risk_core::SettlementTier::City => 2.2,
                        risk_core::SettlementTier::Metropolis => 3.6,
                    };
                }
                if let Some(b) = game.campaign.buildings.get(tid) {
                    camp_bonus += if b.damaged { 0.4 } else { 1.4 };
                }
            }
        }

        *score_slot =
            owned_f + claim_bonus + shape_bonus + camp_bonus - exposed_cap_penalty - supply_penalty;
    }

    // Softmax win probabilities over surviving nations.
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
                let e = ((s - alive_max) / 6.0).exp();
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
