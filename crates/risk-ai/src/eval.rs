use std::collections::BTreeSet;
use std::sync::OnceLock;

use risk_core::{Game, GameMode};
use risk_map::AdjacencyTable;
use serde::{Deserialize, Serialize};

use crate::board::{Bitset, CampaignCache, FastBoard};

/// Tunable linear evaluation weights (optimized offline via `risk-ai train` / `selfplay`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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

fn hardcoded_default_weights() -> EvalWeights {
    EvalWeights {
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

impl Default for EvalWeights {
    fn default() -> Self {
        static ACTIVE: OnceLock<EvalWeights> = OnceLock::new();
        *ACTIVE.get_or_init(|| {
            serde_json::from_str::<WeightsArtifact>(include_str!(
                "../../../res/config/riskgine/weights.json"
            ))
            .ok()
            .filter(|artifact| artifact.validate().is_ok())
            .map(|artifact| artifact.weights)
            .unwrap_or_else(hardcoded_default_weights)
        })
    }
}

/// Small weights-only artifact written by `risk-ai train` and the owner-only `/train` command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeightsArtifact {
    pub engine_version: String,
    pub evaluator_version: u32,
    pub trained_at: u64,
    #[serde(default)]
    pub matches: usize,
    #[serde(default)]
    pub positions: usize,
    #[serde(default)]
    pub move_samples: usize,
    #[serde(default)]
    pub train_loss: f32,
    #[serde(default)]
    pub validation_loss: f32,
    pub weights: EvalWeights,
}

impl WeightsArtifact {
    /// Validates schema-level invariants so CI and runtime reject corrupt weight files.
    pub fn validate(&self) -> Result<(), String> {
        if self.engine_version.trim().is_empty() {
            return Err("engineVersion must not be empty".to_owned());
        }
        if self.evaluator_version == 0 {
            return Err("evaluatorVersion must be positive".to_owned());
        }
        let w = &self.weights;
        let fields = [
            w.territory,
            w.claims_per_turn,
            w.claim_breakpoint,
            w.interior,
            w.frontier,
            w.growth_reach,
            w.component_penalty,
            w.supply_penalty,
            w.counter_threat,
            w.campaign_income,
        ];
        if fields.iter().any(|v| !v.is_finite()) {
            return Err("weights must all be finite".to_owned());
        }
        if fields.iter().any(|v| *v < 0.0) || w.territory <= 0.0 || w.claim_breakpoint <= 0.0 {
            return Err(
                "weights must be non-negative with positive territory/breakpoint".to_owned(),
            );
        }
        Ok(())
    }
}

/// Parses and validates the checked-in default weights artifact.
pub fn embedded_weights_artifact() -> WeightsArtifact {
    serde_json::from_str::<WeightsArtifact>(include_str!(
        "../../../res/config/riskgine/weights.json"
    ))
    .unwrap_or_else(|_| WeightsArtifact {
        engine_version: crate::RISKGINE_VERSION.to_owned(),
        evaluator_version: crate::EVALUATOR_VERSION,
        trained_at: 0,
        matches: 0,
        positions: 0,
        move_samples: 0,
        train_loss: 0.0,
        validation_loss: 0.0,
        weights: hardcoded_default_weights(),
    })
}

/// Result of a Riskgine v7 static + counter-threat evaluation across all surviving nations.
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

#[derive(Clone, Copy, Debug)]
struct PhaseMultipliers {
    expansion: f32,
    claims: f32,
    capital_security: f32,
    border_efficiency: f32,
    elimination: f32,
}

#[inline]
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

/// Fast incremental scorer reading O(1) maintained `EvalState` counters plus stack `Bitset`
/// unique-expansion scan and optional integer-indexed `CampaignCache` (zero string hashing).
pub fn score_nation_with_cache(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    camp_cache: Option<&CampaignCache>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    let owned = board.territory_count(nation_idx);
    if owned == 0 {
        return -100.0;
    }
    let n_tiles = board.num_tiles();
    let threshold = board.constants.claim_increase_threshold.max(1) as f32;
    let pm = phase_multipliers(board.phase_progress());

    let interior = board.eval_state.interior_count[nation_idx] as f32;
    let frontier = board.eval_state.frontier_count[nation_idx] as f32;
    let exposed_cap_edges = board.eval_state.exposed_cap_edges[nation_idx] as f32;
    let cap_base = if board.mode == GameMode::Regicide {
        6.5
    } else {
        1.0
    };
    let exposed_cap_penalty = cap_base * exposed_cap_edges * pm.capital_security;

    // Deduplicated free expansion reach via stack-allocated Bitset (zero heap alloc <= 320 tiles).
    let mut unique_free = Bitset::new(n_tiles);
    let mut unsupplied_cnt = 0usize;
    let mut camp_bonus = 0.0f32;
    let mut visible_income = 0.0f32;
    let mut ammo_camps = 0usize;
    let mut silos = 0usize;

    for ti in 0..n_tiles {
        if board.owner[ti] != Some(nation_idx) {
            continue;
        }
        for &nb in board.adj(ti) {
            if board.owner[nb].is_none() {
                unique_free.set(nb);
            }
        }
        if let Some(cc) = camp_cache {
            if board.campaign_enabled {
                if cc.tile_unsupplied.contains(ti) {
                    unsupplied_cnt += 1;
                }
                camp_bonus += cc.tile_bonus[ti];
                visible_income += cc.tile_income[ti];
                if cc.tile_is_ammo_camp.contains(ti) {
                    ammo_camps += 1;
                }
                if cc.tile_is_silo.contains(ti) {
                    silos += 1;
                }
            }
        } else if board.campaign_enabled
            && !unsupplied.is_empty()
            && unsupplied.contains(&board.ids()[ti])
        {
            unsupplied_cnt += 1;
        }
    }
    if board.campaign_enabled {
        if let Some(cc) = camp_cache {
            camp_bonus += visible_income * weights.campaign_income;
            camp_bonus += ammo_camps as f32 * 0.9;
            camp_bonus += silos as f32 * 3.5;
            camp_bonus += cc.nation_misc_bonus[nation_idx];
        }
    }

    let owned_f = owned as f32;
    let claims_now = board.claim_allowance(nation_idx) as f32;
    let claim_bonus = claims_now * weights.claims_per_turn * pm.claims
        + (owned_f / threshold).fract() * weights.claim_breakpoint * 0.35 * pm.claims;

    let shape_bonus =
        ((interior * weights.interior) - (frontier * weights.frontier)) * pm.border_efficiency;
    let expansion_bonus =
        (unique_free.count_ones() as f32 * weights.growth_reach).min(3.5) * pm.expansion;

    let comps = board.connected_components(nation_idx);
    let comp_penalty = if comps > 1 {
        ((comps - 1) as f32 * weights.component_penalty).min(3.5)
    } else {
        0.0
    };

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

/// Unified core positional scorer kept for API compatibility.
pub fn score_nation_core(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    let camp_cache = game.map(|g| CampaignCache::build(g, board, unsupplied));
    score_nation_with_cache(
        board,
        game,
        unsupplied,
        camp_cache.as_ref(),
        weights,
        nation_idx,
    )
}

/// Evaluates public board state for all nations using default tuned weights.
pub fn evaluate_board(board: &FastBoard, game: &Game, adjacency: &AdjacencyTable) -> EvalResult {
    evaluate_board_with_weights(board, game, adjacency, &EvalWeights::default())
}

/// Fast clone-free board-only evaluation for rollouts (no `Game` clone required).
pub fn evaluate_fast_board(board: &FastBoard, weights: &EvalWeights, nation_idx: usize) -> f32 {
    let empty = BTreeSet::new();
    score_nation_with_cache(board, None, &empty, None, weights, nation_idx)
}

/// Campaign-aware fast rollout evaluation using integer-indexed `CampaignCache`.
pub fn evaluate_fast_board_with_campaign(
    board: &FastBoard,
    camp_cache: &CampaignCache,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    let empty = BTreeSet::new();
    score_nation_with_cache(board, None, &empty, Some(camp_cache), weights, nation_idx)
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
    let camp_cache = CampaignCache::build(game, board, &unsupplied);
    for (ni, score_slot) in scores.iter_mut().enumerate() {
        *score_slot = score_nation_with_cache(
            board,
            Some(game),
            &unsupplied,
            Some(&camp_cache),
            weights,
            ni,
        );
    }

    // Calibrated softmax temperature (validated via `risk-ai selfplay` across real .rsm maps).
    let scale = (board.num_tiles() as f32 / 6.0).clamp(12.0, 32.0);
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
