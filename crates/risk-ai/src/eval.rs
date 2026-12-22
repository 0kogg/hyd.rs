use std::collections::BTreeSet;
use std::sync::OnceLock;

use risk_core::{Game, GameMode};
use risk_map::AdjacencyTable;
use serde::{Deserialize, Serialize};

use crate::board::{Bitset, CampaignCache, FastBoard};
use crate::nnue::{NnueNetwork, NNUE_FEATURE_COUNT};

/// Current weights-only artifact schema. Schema 1 was Riskgine v7's 10 linear weights;
/// schema 2 added the 5 extra state features; schema 3 adds the optional NNUE payload.
pub const WEIGHTS_SCHEMA_VERSION: u32 = 3;

/// Tunable evaluation weights (15 linear features, optimized offline via `risk-ai train` / `selfplay`).
/// Newer fields have serde defaults so v7 (10-field) weight artifacts migrate transparently.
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
    #[serde(default = "default_capital_defense")]
    pub capital_defense: f32,
    #[serde(default = "default_chokepoint")]
    pub chokepoint: f32,
    #[serde(default = "default_contested_reach")]
    pub contested_reach: f32,
    #[serde(default = "default_border_pressure")]
    pub border_pressure: f32,
    #[serde(default = "default_weak_enemy_bonus")]
    pub weak_enemy_bonus: f32,
}

fn default_capital_defense() -> f32 {
    1.0
}
fn default_chokepoint() -> f32 {
    0.08
}
fn default_contested_reach() -> f32 {
    0.05
}
fn default_border_pressure() -> f32 {
    0.04
}
fn default_weak_enemy_bonus() -> f32 {
    0.08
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
        capital_defense: default_capital_defense(),
        chokepoint: default_chokepoint(),
        contested_reach: default_contested_reach(),
        border_pressure: default_border_pressure(),
        weak_enemy_bonus: default_weak_enemy_bonus(),
    }
}

impl EvalWeights {
    /// Optional per-mode override filename (e.g. `weights-blitzkrieg.json`).
    pub fn mode_weights_filename(mode: GameMode) -> &'static str {
        match mode {
            GameMode::Conquest => "weights-conquest.json",
            GameMode::Regicide => "weights-regicide.json",
            GameMode::Blitzkrieg => "weights-blitzkrieg.json",
            GameMode::Brawl => "weights-brawl.json",
        }
    }

    /// Loads a dedicated per-mode `WeightsArtifact` from `config_dir` when present and valid,
    /// falling back seamlessly to `EvalWeights::for_mode(mode, campaign)`.
    pub fn load_for_mode(config_dir: &std::path::Path, mode: GameMode, campaign: bool) -> Self {
        let path = config_dir.join(Self::mode_weights_filename(mode));
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(artifact) = serde_json::from_str::<WeightsArtifact>(&raw) {
                if artifact.validate().is_ok() {
                    let mut w = artifact.weights;
                    if campaign {
                        w.campaign_income *= 1.45;
                        w.supply_penalty *= 1.35;
                    }
                    return w;
                }
            }
        }
        Self::for_mode(mode, campaign)
    }

    /// Derives mode-tuned weights from the active trained baseline (no schema breakage).
    pub fn for_mode(mode: GameMode, campaign: bool) -> Self {
        let mut w = Self::default();
        match mode {
            GameMode::Blitzkrieg => {
                // Defense dice do nothing in Blitzkrieg; pocket cuts & expansion speed dominate.
                w.supply_penalty *= 1.9;
                w.growth_reach *= 1.35;
                w.weak_enemy_bonus *= 1.4;
                w.interior *= 0.55;
                w.frontier *= 0.55;
                w.capital_defense *= 0.45;
            }
            GameMode::Regicide => {
                // Losing your capital is instant elimination.
                w.capital_defense *= 2.6;
                w.counter_threat *= 1.5;
                w.chokepoint *= 1.35;
            }
            GameMode::Brawl => {
                // 1-claim cap during expansion rewards compact defensible growth.
                w.interior *= 1.25;
                w.component_penalty *= 1.25;
            }
            GameMode::Conquest => {}
        }
        if campaign {
            w.campaign_income *= 1.45;
            w.supply_penalty *= 1.35;
        }
        w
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

fn default_weights_schema() -> u32 {
    1
}

/// Small weights-only artifact written by `risk-ai train` and the owner-only `/train` command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeightsArtifact {
    #[serde(default = "default_weights_schema")]
    pub schema_version: u32,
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
    /// Optional tiny nonlinear network trained from the same consented replay positions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nnue: Option<NnueNetwork>,
}

impl WeightsArtifact {
    /// Validates schema-level invariants so CI and runtime reject corrupt weight files.
    pub fn validate(&self) -> Result<(), String> {
        if self.engine_version.trim().is_empty() {
            return Err("engineVersion must not be empty".to_owned());
        }
        if self.schema_version == 0 || self.schema_version > WEIGHTS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported schemaVersion {} (max {})",
                self.schema_version, WEIGHTS_SCHEMA_VERSION
            ));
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
            w.capital_defense,
            w.chokepoint,
            w.contested_reach,
            w.border_pressure,
            w.weak_enemy_bonus,
        ];
        if fields.iter().any(|v| !v.is_finite()) {
            return Err("weights must all be finite".to_owned());
        }
        if fields.iter().any(|v| *v < 0.0) || w.territory <= 0.0 || w.claim_breakpoint <= 0.0 {
            return Err(
                "weights must be non-negative with positive territory/breakpoint".to_owned(),
            );
        }
        if let Some(net) = &self.nnue {
            net.validate()?;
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
        schema_version: WEIGHTS_SCHEMA_VERSION,
        engine_version: crate::RISKGINE_VERSION.to_owned(),
        evaluator_version: crate::EVALUATOR_VERSION,
        trained_at: 0,
        matches: 0,
        positions: 0,
        move_samples: 0,
        train_loss: 0.0,
        validation_loss: 0.0,
        weights: hardcoded_default_weights(),
        nnue: None,
    })
}

#[cfg(feature = "nnue")]
struct ActiveNnue {
    weights: EvalWeights,
    network: NnueNetwork,
}

#[cfg(feature = "nnue")]
fn active_nnue() -> Option<&'static ActiveNnue> {
    static ACTIVE: OnceLock<Option<ActiveNnue>> = OnceLock::new();
    ACTIVE
        .get_or_init(|| {
            let artifact = embedded_weights_artifact();
            artifact.validate().ok()?;
            let network = artifact.nnue?;
            if !network.enabled {
                return None;
            }
            Some(ActiveNnue {
                weights: artifact.weights,
                network,
            })
        })
        .as_ref()
}

#[cfg(not(feature = "nnue"))]
fn active_nnue() -> Option<&'static ActiveNnue> {
    None
}

#[cfg(not(feature = "nnue"))]
struct ActiveNnue;

#[cfg(not(feature = "nnue"))]
impl ActiveNnue {
    fn matches(&self, _weights: &EvalWeights) -> bool {
        false
    }
    fn residual(&self, _features: &[f32; NNUE_FEATURE_COUNT]) -> f32 {
        0.0
    }
}

#[cfg(feature = "nnue")]
impl ActiveNnue {
    fn matches(&self, weights: &EvalWeights) -> bool {
        self.weights == *weights
    }
    fn residual(&self, features: &[f32; NNUE_FEATURE_COUNT]) -> f32 {
        self.network.forward(features)
    }
}

/// Result of a Riskgine v7.1 static + counter-threat evaluation across all surviving nations.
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

struct NationTerms {
    linear: f32,
    features: [f32; NNUE_FEATURE_COUNT],
}

/// Shared feature/evaluator core used by both the linear scorer and the NNUE feature extractor.
fn nation_terms(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    camp_cache: Option<&CampaignCache>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> Option<NationTerms> {
    let owned = board.territory_count(nation_idx);
    if owned == 0 {
        return None;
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
    let exposed_cap_penalty =
        cap_base * exposed_cap_edges * weights.capital_defense * pm.capital_security;

    // Deduplicated free expansion reach via stack-allocated Bitset (zero heap alloc <= 320 tiles).
    let mut unique_free = Bitset::new(n_tiles);
    let mut enemy_border_seen = Bitset::new(n_tiles);
    let mut contested_seen = Bitset::new(n_tiles);
    let mut unsupplied_cnt = 0usize;
    let mut camp_bonus = 0.0f32;
    let mut visible_income = 0.0f32;
    let mut ammo_camps = 0usize;
    let mut silos = 0usize;
    let mut chokepoints = 0usize;
    let mut contested_tiles = 0usize;
    let mut enemy_edges = 0usize;
    let mut bordering_enemy_mask = 0u64;

    for ti in 0..n_tiles {
        if board.owner[ti] != Some(nation_idx) {
            continue;
        }
        let mut friendly_nbs = 0usize;
        let mut enemy_nbs = 0usize;
        for &nb in board.adj(ti) {
            match board.owner[nb] {
                None => {
                    unique_free.set(nb);
                }
                Some(o) if o == nation_idx => {
                    friendly_nbs += 1;
                }
                Some(o) => {
                    if !board.are_allied(nation_idx, o) {
                        enemy_nbs += 1;
                        enemy_edges += 1;
                        if o < 64 {
                            bordering_enemy_mask |= 1u64 << o;
                        }
                        if enemy_border_seen.contains(nb) {
                            if !contested_seen.contains(nb) {
                                contested_seen.set(nb);
                                contested_tiles += 1;
                            }
                        } else {
                            enemy_border_seen.set(nb);
                        }
                    }
                }
            }
        }
        if friendly_nbs >= 2 && enemy_nbs > 0 {
            chokepoints += 1;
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
    let mut weak_enemies = 0usize;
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
            if owned_f >= ec as f32 * 1.25 {
                weak_enemies += 1;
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

    // v7.1 extra state features beyond the original 10 weights.
    let chokepoint_bonus = chokepoints as f32 * weights.chokepoint * pm.border_efficiency;
    let contested_bonus = contested_tiles as f32 * weights.contested_reach * pm.expansion;
    let weak_enemy_bonus = weak_enemies as f32 * weights.weak_enemy_bonus * pm.elimination;
    let border_pressure_penalty =
        enemy_edges as f32 * weights.border_pressure * pm.border_efficiency;

    // Multi-front dogpile awareness in 3p+ games: penalize overextending against many rivals
    // when you are already leading in territory (encourages cleaner fronts & consolidation).
    let bordering_enemies = bordering_enemy_mask.count_ones() as usize;
    let dogpile_penalty = if alive_enemies >= 2 && bordering_enemies >= 2 && owned > max_enemy_tiles
    {
        let lead_frac =
            ((owned_f - max_enemy_tiles as f32) / n_tiles.max(1) as f32).clamp(0.0, 0.5);
        (bordering_enemies - 1) as f32 * (0.35 + lead_frac * 3.0) * pm.border_efficiency
    } else {
        0.0
    };

    let linear = owned_f * weights.territory
        + claim_bonus
        + shape_bonus
        + expansion_bonus
        + rival_bonus
        + camp_bonus
        + chokepoint_bonus
        + contested_bonus
        + weak_enemy_bonus
        - comp_penalty
        - exposed_cap_penalty
        - supply_penalty
        - counter_threat
        - border_pressure_penalty
        - dogpile_penalty;

    let inv_owned = 1.0 / owned_f.max(1.0);
    let inv_tiles = 1.0 / n_tiles.max(1) as f32;
    let inv_enemies = 1.0 / alive_enemies.max(1) as f32;
    let features = [
        (owned_f * inv_tiles).clamp(0.0, 1.0),
        (claims_now / 12.0).clamp(0.0, 1.0),
        (owned_f / threshold).fract().clamp(0.0, 1.0),
        (interior * inv_owned).clamp(0.0, 1.0),
        (frontier * inv_owned).clamp(0.0, 1.0),
        (unique_free.count_ones() as f32 * inv_tiles).clamp(0.0, 1.0),
        (comps.saturating_sub(1) as f32 / 4.0).clamp(0.0, 1.0),
        (unsupplied_cnt as f32 * inv_owned).clamp(0.0, 1.0),
        (counter_threat * inv_owned / 5.0).clamp(0.0, 1.0),
        (camp_bonus * inv_owned / 10.0).clamp(0.0, 1.0),
        (exposed_cap_edges * inv_owned / 4.0).clamp(0.0, 1.0),
        (chokepoints as f32 * inv_owned).clamp(0.0, 1.0),
        (contested_tiles as f32 * inv_tiles).clamp(0.0, 1.0),
        (enemy_edges as f32 * inv_owned / 4.0).clamp(0.0, 1.0),
        (weak_enemies as f32 * inv_enemies).clamp(0.0, 1.0),
        board.phase_progress().clamp(0.0, 1.0),
    ];

    Some(NationTerms { linear, features })
}

/// Fast incremental linear scorer (never applies the optional NNUE residual).
pub fn score_nation_linear_with_cache(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    camp_cache: Option<&CampaignCache>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    nation_terms(board, game, unsupplied, camp_cache, weights, nation_idx)
        .map(|t| t.linear)
        .unwrap_or(-100.0)
}

/// Fast incremental scorer reading O(1) maintained `EvalState` counters plus stack `Bitset`
/// unique-expansion scan and optional integer-indexed `CampaignCache`. Applies the optional
/// NNUE residual only when the `nnue` feature is enabled and the embedded artifact carries an
/// enabled valid network matching the active weights; otherwise returns the linear score.
pub fn score_nation_with_cache(
    board: &FastBoard,
    game: Option<&Game>,
    unsupplied: &BTreeSet<String>,
    camp_cache: Option<&CampaignCache>,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    let Some(terms) = nation_terms(board, game, unsupplied, camp_cache, weights, nation_idx) else {
        return -100.0;
    };
    match active_nnue() {
        Some(active) if active.matches(weights) => terms.linear + active.residual(&terms.features),
        _ => terms.linear,
    }
}

/// Extracts the normalized feature vector used by the NNUE-style residual evaluator.
pub fn extract_nnue_features(
    board: &FastBoard,
    weights: &EvalWeights,
    nation_idx: usize,
) -> [f32; NNUE_FEATURE_COUNT] {
    let empty = BTreeSet::new();
    nation_terms(board, None, &empty, None, weights, nation_idx)
        .map(|t| t.features)
        .unwrap_or([0.0; NNUE_FEATURE_COUNT])
}

/// Campaign-aware NNUE feature extractor passing cached economy, ammo, silo, and supply features.
pub fn extract_nnue_features_with_campaign(
    board: &FastBoard,
    camp_cache: &CampaignCache,
    weights: &EvalWeights,
    nation_idx: usize,
) -> [f32; NNUE_FEATURE_COUNT] {
    let empty = BTreeSet::new();
    nation_terms(board, None, &empty, Some(camp_cache), weights, nation_idx)
        .map(|t| t.features)
        .unwrap_or([0.0; NNUE_FEATURE_COUNT])
}

/// Linear-only score helper used by training/logging and as the universal fallback.
pub fn linear_score_nation(board: &FastBoard, weights: &EvalWeights, nation_idx: usize) -> f32 {
    let empty = BTreeSet::new();
    score_nation_linear_with_cache(board, None, &empty, None, weights, nation_idx)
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

/// Evaluates public board state for all nations using mode-specific tuned weights.
pub fn evaluate_board(board: &FastBoard, game: &Game, adjacency: &AdjacencyTable) -> EvalResult {
    let weights = EvalWeights::for_mode(board.mode, board.campaign_enabled);
    evaluate_board_with_weights(board, game, adjacency, &weights)
}

/// Fast clone-free board-only evaluation for rollouts (no `Game` clone required).
pub fn evaluate_fast_board(board: &FastBoard, weights: &EvalWeights, nation_idx: usize) -> f32 {
    let empty = BTreeSet::new();
    score_nation_with_cache(board, None, &empty, None, weights, nation_idx)
}

/// Explicit linear-only fast board evaluation (used for deterministic training/TT baselines).
pub fn evaluate_fast_board_linear(
    board: &FastBoard,
    weights: &EvalWeights,
    nation_idx: usize,
) -> f32 {
    linear_score_nation(board, weights, nation_idx)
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
