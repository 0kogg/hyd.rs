use serde::{Deserialize, Serialize};

use crate::board::{splitmix64, FastBoard};
use crate::eval::{extract_nnue_features, linear_score_nation, EvalWeights};

/// Number of normalized board-state inputs fed to the tiny nonlinear evaluator.
pub const NNUE_FEATURE_COUNT: usize = 16;
/// Default hidden width for the tiny 1-hidden-layer network.
pub const NNUE_DEFAULT_HIDDEN: usize = 8;
/// Schema version for the weights-only network payload.
pub const NNUE_SCHEMA_VERSION: u32 = 1;

fn default_nnue_schema_version() -> u32 {
    NNUE_SCHEMA_VERSION
}

/// Tiny deterministic nonlinear evaluator in the spirit of NNUE:
/// a feature extractor feeding a 1-hidden-layer tanh MLP whose output is a residual
/// added to the linear evaluator. All parameters are plain finite weights so the
/// network round-trips as deterministic JSON with no external runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NnueNetwork {
    #[serde(default = "default_nnue_schema_version")]
    pub schema_version: u32,
    pub inputs: usize,
    pub hidden: usize,
    /// Whether the runtime may activate this network when the `nnue` feature is enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Row-major `[inputs * hidden]` input-to-hidden weights.
    pub w1: Vec<f32>,
    pub b1: Vec<f32>,
    /// Hidden-to-output weights (`[hidden]`).
    pub w2: Vec<f32>,
    pub b2: f32,
}

impl NnueNetwork {
    /// Fresh deterministic small random initialization (seedable, no OS randomness).
    pub fn seeded(hidden: usize, seed: u64, enabled: bool) -> Self {
        let hidden = hidden.clamp(1, 32);
        let mut state = splitmix64(seed ^ 0x4e4e_5545_5631_0001);
        let mut next_unit = || {
            state = splitmix64(state);
            ((state >> 11) as f64 / ((1u64 << 53) as f64)) as f32 * 2.0 - 1.0
        };
        let w1 = (0..NNUE_FEATURE_COUNT * hidden)
            .map(|_| next_unit() * 0.18)
            .collect();
        let b1 = vec![0.0; hidden];
        let w2 = (0..hidden).map(|_| next_unit() * 0.06).collect();
        Self {
            schema_version: NNUE_SCHEMA_VERSION,
            inputs: NNUE_FEATURE_COUNT,
            hidden,
            enabled,
            w1,
            b1,
            w2,
            b2: 0.0,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version == 0 || self.schema_version > NNUE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported nnue schemaVersion {}",
                self.schema_version
            ));
        }
        if self.inputs != NNUE_FEATURE_COUNT {
            return Err(format!(
                "nnue inputs must be {NNUE_FEATURE_COUNT}, got {}",
                self.inputs
            ));
        }
        if self.hidden == 0 || self.hidden > 64 {
            return Err(format!(
                "nnue hidden must be in 1..=64, got {}",
                self.hidden
            ));
        }
        if self.w1.len() != self.inputs * self.hidden
            || self.b1.len() != self.hidden
            || self.w2.len() != self.hidden
        {
            return Err("nnue parameter dimensions do not match inputs/hidden".to_owned());
        }
        if self
            .w1
            .iter()
            .chain(self.b1.iter())
            .chain(self.w2.iter())
            .copied()
            .chain(std::iter::once(self.b2))
            .any(|v| !v.is_finite())
        {
            return Err("nnue parameters must all be finite".to_owned());
        }
        Ok(())
    }

    /// Raw residual output for one feature vector. Returns `None` on shape mismatch.
    pub fn try_forward(&self, features: &[f32; NNUE_FEATURE_COUNT]) -> Option<f32> {
        if self.inputs != NNUE_FEATURE_COUNT
            || self.hidden == 0
            || self.w1.len() != self.inputs * self.hidden
            || self.b1.len() != self.hidden
            || self.w2.len() != self.hidden
        {
            return None;
        }
        let hidden = self.hidden;
        let mut out = self.b2;
        for j in 0..hidden {
            let mut z = self.b1[j];
            for (i, &x) in features.iter().enumerate() {
                z += x * self.w1[i * hidden + j];
            }
            out += self.w2[j] * z.tanh();
        }
        out.is_finite().then_some(out)
    }

    #[inline]
    pub fn forward(&self, features: &[f32; NNUE_FEATURE_COUNT]) -> f32 {
        self.try_forward(features).unwrap_or(0.0)
    }
}

/// Extracts the feature vector for an explicit network (useful for tests/fallbacks).
pub fn nnue_features_for(
    board: &FastBoard,
    weights: &EvalWeights,
    nation_idx: usize,
) -> [f32; NNUE_FEATURE_COUNT] {
    extract_nnue_features(board, weights, nation_idx)
}

/// Scores `nation_idx` with an explicit network on top of the linear evaluator.
/// Returns `None` if the network is invalid/shape-mismatched, allowing linear fallback.
pub fn score_nnue_with_network(
    board: &FastBoard,
    weights: &EvalWeights,
    nation_idx: usize,
    network: &NnueNetwork,
) -> Option<f32> {
    if board.territory_count(nation_idx) == 0 {
        return Some(-100.0);
    }
    if network.validate().is_err() {
        return None;
    }
    let features = extract_nnue_features(board, weights, nation_idx);
    let residual = network.try_forward(&features)?;
    Some(linear_score_nation(board, weights, nation_idx) + residual)
}

#[derive(Clone, Debug)]
struct NnueTrainingPosition {
    importance: f32,
    /// (linear score, feature vector, is winner) for each living nation.
    nations: Vec<(f32, [f32; NNUE_FEATURE_COUNT], bool)>,
}

fn build_positions(
    samples: &[crate::train::ReplaySample],
    weights: &EvalWeights,
) -> Vec<NnueTrainingPosition> {
    let mut out = Vec::with_capacity(samples.len());
    for sample in samples {
        let board = &sample.board;
        let mut nations = Vec::new();
        for ni in 0..board.nation_ids.len() {
            if board.territory_count(ni) == 0 {
                continue;
            }
            let linear = linear_score_nation(board, weights, ni);
            let features = extract_nnue_features(board, weights, ni);
            nations.push((linear, features, ni == sample.winner_idx));
        }
        if nations.len() >= 2 && nations.iter().any(|(_, _, won)| *won) {
            out.push(NnueTrainingPosition {
                nations,
                importance: sample.importance,
            });
        }
    }
    out
}

fn nnue_loss_and_grads(
    positions: &[NnueTrainingPosition],
    network: &NnueNetwork,
    accumulate_grads: bool,
) -> (f32, Vec<f32>, Vec<f32>, Vec<f32>, f32) {
    let hidden = network.hidden;
    let mut w1_grad = if accumulate_grads {
        vec![0.0f32; network.w1.len()]
    } else {
        Vec::new()
    };
    let mut b1_grad = if accumulate_grads {
        vec![0.0f32; hidden]
    } else {
        Vec::new()
    };
    let mut w2_grad = if accumulate_grads {
        vec![0.0f32; hidden]
    } else {
        Vec::new()
    };
    let mut b2_grad = 0.0f32;
    let mut loss = 0.0f64;
    let mut slots = 0.0;

    for pos in positions {
        let alive_len = pos.nations.len();
        if alive_len < 2 {
            continue;
        }
        let mut scores = Vec::with_capacity(alive_len);
        let mut activations = Vec::with_capacity(alive_len);
        for (linear, features, _) in &pos.nations {
            let mut a = vec![0.0f32; hidden];
            let mut out = network.b2;
            for j in 0..hidden {
                let mut z = network.b1[j];
                for (i, &x) in features.iter().enumerate() {
                    z += x * network.w1[i * hidden + j];
                }
                let aj = z.tanh();
                a[j] = aj;
                out += network.w2[j] * aj;
            }
            scores.push(*linear + out);
            activations.push(a);
        }
        let total: f32 = scores.iter().sum();
        let mut d_scores = if accumulate_grads {
            vec![0.0f32; alive_len]
        } else {
            Vec::new()
        };
        for (i, (&score_i, &(_, _, is_winner))) in scores.iter().zip(pos.nations.iter()).enumerate()
        {
            let y = if is_winner { 1.0f32 } else { 0.0 };
            let mean_others = (total - score_i) / (alive_len - 1) as f32;
            let d = score_i - mean_others;
            let pred = 1.0 / (1.0 + (-d / 4.0).exp());
            let err = pred - y;
            loss += (err as f64) * (err as f64) * pos.importance as f64;
            slots += pos.importance as f64;
            if accumulate_grads {
                let dloss_dpred = 2.0 * err * pos.importance / alive_len as f32;
                let dpred_dd = pred * (1.0 - pred) / 4.0;
                let dloss_dd = dloss_dpred * dpred_dd;
                d_scores[i] += dloss_dd;
                let share = -dloss_dd / (alive_len - 1) as f32;
                for (k, slot) in d_scores.iter_mut().enumerate() {
                    if k != i {
                        *slot += share;
                    }
                }
            }
        }
        if accumulate_grads {
            for (k, &d_score) in d_scores.iter().enumerate() {
                let a = &activations[k];
                b2_grad += d_score;
                for j in 0..hidden {
                    w2_grad[j] += d_score * a[j];
                    let dz = d_score * network.w2[j] * (1.0 - a[j] * a[j]);
                    b1_grad[j] += dz;
                    for (i, &x) in pos.nations[k].1.iter().enumerate() {
                        w1_grad[i * hidden + j] += dz * x;
                    }
                }
            }
        }
    }
    let avg = if slots == 0.0 {
        0.0
    } else {
        (loss / slots) as f32
    };
    (avg, w1_grad, b1_grad, w2_grad, b2_grad)
}

/// Loss of the nonlinear network on labeled positions (residual over `linear_weights`).
pub fn nnue_position_loss(
    samples: &[crate::train::ReplaySample],
    linear_weights: &EvalWeights,
    network: &NnueNetwork,
) -> f32 {
    if network.validate().is_err() {
        return crate::train::replay_loss(samples, linear_weights);
    }
    let positions = build_positions(samples, linear_weights);
    nnue_loss_and_grads(&positions, network, false).0
}

/// Deterministic tiny-network training loop over labeled replay positions.
/// Uses fixed initialization, fixed sample order, and no clock/random state, so identical
/// input positions always produce identical weights (CI-reproducible).
pub fn train_nnue_network(
    samples: &[crate::train::ReplaySample],
    linear_weights: &EvalWeights,
) -> Option<NnueNetwork> {
    let positions = build_positions(samples, linear_weights);
    if positions.is_empty() {
        return None;
    }
    let mut network = NnueNetwork::seeded(NNUE_DEFAULT_HIDDEN, 0x7631_4e4e_5545, true);
    let n = positions.len();
    let epochs = if n <= 32 {
        80
    } else if n <= 256 {
        30
    } else {
        12
    };
    let base_lr = 0.06f32;
    for epoch in 0..epochs {
        let (_, mut w1_grad, mut b1_grad, mut w2_grad, b2_grad) =
            nnue_loss_and_grads(&positions, &network, true);
        let inv_n = 1.0 / positions.iter().map(|p| p.importance).sum::<f32>();
        let lr = base_lr * (1.0 - epoch as f32 / epochs as f32).max(0.15);
        for (w, g) in network.w1.iter_mut().zip(w1_grad.iter_mut()) {
            *w = (*w - lr * (*g * inv_n).clamp(-4.0, 4.0)).clamp(-8.0, 8.0);
        }
        for (b, g) in network.b1.iter_mut().zip(b1_grad.iter_mut()) {
            *b = (*b - lr * (*g * inv_n).clamp(-4.0, 4.0)).clamp(-8.0, 8.0);
        }
        for (w, g) in network.w2.iter_mut().zip(w2_grad.iter_mut()) {
            *w = (*w - lr * (*g * inv_n).clamp(-4.0, 4.0)).clamp(-8.0, 8.0);
        }
        network.b2 = (network.b2 - lr * (b2_grad * inv_n).clamp(-4.0, 4.0)).clamp(-8.0, 8.0);
    }
    network.enabled = true;
    network.validate().ok()?;
    Some(network)
}

/// Evaluates `nation_idx` with a linear fallback when the network is missing/invalid.
pub fn evaluate_fast_board_nnue_fallback(
    board: &FastBoard,
    weights: &EvalWeights,
    network: Option<&NnueNetwork>,
    nation_idx: usize,
) -> f32 {
    if let Some(net) = network {
        if let Some(score) = score_nnue_with_network(board, weights, nation_idx, net) {
            return score;
        }
    }
    linear_score_nation(board, weights, nation_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{
        Game, GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
        LegacyTerritoryIdentity, StringId, TerritoryType,
    };
    use risk_map::{AdjacencyTable, Border, RkmMap, Territory};

    fn test_adj() -> AdjacencyTable {
        let vertices = ["A", "B", "C", "D"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = [("A", "B"), ("B", "C"), ("C", "D")]
            .into_iter()
            .map(|(a, b)| Border {
                from: a.to_owned(),
                to: b.to_owned(),
            })
            .collect();
        AdjacencyTable::from_map(&RkmMap {
            codename: "nnue-test".to_owned(),
            display_name: "NNUE Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        })
    }

    fn claim(nid: &str, tid: &str, kind: TerritoryType) -> LegacyClaim {
        LegacyClaim {
            identifier: StringId::new(nid),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: kind,
            },
        }
    }

    fn test_board() -> FastBoard {
        let adj = test_adj();
        let mut game = Game::new(
            "g-nnue",
            GameMode::Conquest,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "nnue-test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "D", TerritoryType::Capital),
            claim(&n1, "B", TerritoryType::Plain),
        ];
        game.phase = GamePhase::Active;
        FastBoard::from_game(&game, &adj)
    }

    #[test]
    fn nnue_forward_validate_and_linear_fallback() {
        let board = test_board();
        let weights = EvalWeights::default();
        let features = nnue_features_for(&board, &weights, 0);
        assert!(features.iter().all(|v| v.is_finite()));
        let net = NnueNetwork::seeded(NNUE_DEFAULT_HIDDEN, 7, true);
        net.validate().unwrap();
        assert!(net.try_forward(&features).unwrap().is_finite());
        let linear = linear_score_nation(&board, &weights, 0);
        let with_net = score_nnue_with_network(&board, &weights, 0, &net).unwrap();
        assert!((with_net - (linear + net.forward(&features))).abs() < 1e-4);
        // Invalid dimensions fall back to the linear evaluator.
        let mut bad = net.clone();
        bad.w1.pop();
        assert!(bad.validate().is_err());
        assert!(score_nnue_with_network(&board, &weights, 0, &bad).is_none());
        let fallback = evaluate_fast_board_nnue_fallback(&board, &weights, Some(&bad), 0);
        assert!((fallback - linear).abs() < 1e-4);
        let json = serde_json::to_string(&net).unwrap();
        let decoded: NnueNetwork = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, net);
    }

    #[test]
    fn nnue_training_is_deterministic_and_reduces_loss() {
        let board = test_board();
        let weights = EvalWeights::default();
        let samples = vec![
            crate::train::ReplaySample {
                board: board.clone(),
                winner_idx: 0,
                source: crate::train::Source::Human,
                importance: 1.0,
            },
            crate::train::ReplaySample {
                board: board.clone(),
                winner_idx: 1,
                source: crate::train::Source::Human,
                importance: 1.0,
            },
        ];
        let a = train_nnue_network(&samples, &weights).unwrap();
        let b = train_nnue_network(&samples, &weights).unwrap();
        assert_eq!(a, b);
        let initial = NnueNetwork::seeded(NNUE_DEFAULT_HIDDEN, 0x7631_4e4e_5545, true);
        let initial_loss = nnue_position_loss(&samples, &weights, &initial);
        let trained_loss = nnue_position_loss(&samples, &weights, &a);
        assert!(trained_loss.is_finite());
        assert!(trained_loss <= initial_loss + 1e-6);
        let encoded_a = serde_json::to_vec(&a).unwrap();
        let encoded_b = serde_json::to_vec(&b).unwrap();
        assert_eq!(encoded_a, encoded_b);
        // Different labels must produce different weights.
        let flipped = vec![
            crate::train::ReplaySample {
                board: board.clone(),
                winner_idx: 1,
                source: crate::train::Source::Human,
                importance: 1.0,
            },
            crate::train::ReplaySample {
                board,
                winner_idx: 0,
                source: crate::train::Source::Human,
                importance: 1.0,
            },
        ];
        let c = train_nnue_network(&flipped, &weights).unwrap();
        assert_ne!(a, c);
    }
}
