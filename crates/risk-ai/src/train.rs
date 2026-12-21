use risk_map::AdjacencyTable;
use risk_storage::{reconstruct_game_at, MatchReplay};

use crate::{evaluate_fast_board, EvalWeights, FastBoard};

/// One labeled position extracted from a consented finished replay.
#[derive(Clone, Debug)]
pub struct ReplaySample {
    pub board: FastBoard,
    pub winner_idx: usize,
}

/// Extracts labeled pre-turn positions from a finished replay.
/// Positions are only produced when a winner is identified and at least two nations are alive.
pub fn samples_from_replay(replay: &MatchReplay, adjacency: &AdjacencyTable) -> Vec<ReplaySample> {
    let Some(winner_name) = replay.winner_name.as_deref() else {
        return Vec::new();
    };
    let Ok(final_game) = reconstruct_game_at(replay, replay.frames.len()) else {
        return Vec::new();
    };
    let Some(winner_player_id) = final_game
        .players
        .iter()
        .find(|p| p.name == winner_name)
        .map(|p| p.identifier.id.clone())
    else {
        return Vec::new();
    };
    let Some(winner_nation_id) = final_game
        .nation_by_leader(&winner_player_id)
        .map(|n| n.identifier.id.clone())
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(replay.frames.len());
    for frame_idx in 0..replay.frames.len() {
        let Ok(game) = reconstruct_game_at(replay, frame_idx) else {
            continue;
        };
        let board = FastBoard::from_game(&game, adjacency);
        let Some(winner_idx) = board.nation_index(&winner_nation_id) else {
            continue;
        };
        let alive = (0..board.nation_ids.len())
            .filter(|&ni| board.territory_count(ni) > 0)
            .count();
        if alive < 2 || board.territory_count(winner_idx) == 0 {
            continue;
        }
        out.push(ReplaySample { board, winner_idx });
    }
    out
}

/// Pairwise winner-vs-field logistic squared error averaged over all living nation slots.
pub fn replay_loss(samples: &[ReplaySample], weights: &EvalWeights) -> f32 {
    let mut loss = 0.0f64;
    let mut slots = 0usize;
    for sample in samples {
        let board = &sample.board;
        let n = board.nation_ids.len();
        let mut scores = vec![0.0f32; n];
        let mut alive = Vec::with_capacity(n);
        for ni in 0..n {
            if board.territory_count(ni) > 0 {
                scores[ni] = evaluate_fast_board(board, weights, ni);
                alive.push(ni);
            }
        }
        let alive_len = alive.len();
        if alive_len < 2 || !alive.contains(&sample.winner_idx) {
            continue;
        }
        let total: f32 = alive.iter().map(|&ni| scores[ni]).sum();
        for ni in alive {
            let y = if ni == sample.winner_idx { 1.0 } else { 0.0 };
            let mean_others = (total - scores[ni]) / (alive_len - 1) as f32;
            let pred = 1.0 / (1.0 + (-(scores[ni] - mean_others) / 4.0).exp());
            loss += ((pred - y) as f64).powi(2);
            slots += 1;
        }
    }
    if slots == 0 {
        0.0
    } else {
        (loss / slots as f64) as f32
    }
}

fn weight_slot(weights: &mut EvalWeights, idx: usize) -> &mut f32 {
    match idx {
        0 => &mut weights.territory,
        1 => &mut weights.claims_per_turn,
        2 => &mut weights.claim_breakpoint,
        3 => &mut weights.interior,
        4 => &mut weights.frontier,
        5 => &mut weights.growth_reach,
        6 => &mut weights.component_penalty,
        7 => &mut weights.supply_penalty,
        8 => &mut weights.counter_threat,
        _ => &mut weights.campaign_income,
    }
}

fn clamp_weight(idx: usize, value: f32) -> f32 {
    match idx {
        0 => value.clamp(0.05, 5.0),
        2 => value.clamp(0.05, 10.0),
        1 | 6 | 7 => value.clamp(0.0, 6.0),
        _ => value.clamp(0.0, 4.0),
    }
}

/// Coordinate-descent trainer over replay-extracted positions.
pub fn tune_eval_weights(mut weights: EvalWeights, samples: &[ReplaySample]) -> EvalWeights {
    if samples.is_empty() {
        return weights;
    }
    let mut best_loss = replay_loss(samples, &weights);
    for step in [0.15f32, 0.05, 0.02] {
        for idx in 0..10 {
            for dir in [-1.0f32, 1.0] {
                let mut candidate = weights;
                let next = clamp_weight(idx, *weight_slot(&mut candidate, idx) + dir * step);
                *weight_slot(&mut candidate, idx) = next;
                let loss = replay_loss(samples, &candidate);
                if loss + 1e-6 < best_loss {
                    best_loss = loss;
                    weights = candidate;
                }
            }
        }
    }
    weights
}

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{
        Game, GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
        LegacyTerritoryIdentity, StringId, TerritoryType,
    };
    use risk_map::{Border, RkmMap, Territory};
    use risk_storage::{diff_claims, MatchReplay, ReplayFrame};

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

    #[test]
    fn empty_replay_samples_are_noops() {
        let weights = EvalWeights::default();
        assert_eq!(replay_loss(&[], &weights), 0.0);
        let tuned = tune_eval_weights(weights, &[]);
        assert_eq!(tuned.claim_breakpoint, weights.claim_breakpoint);
    }

    #[test]
    fn extracts_labeled_positions_and_tunes_finite_loss() {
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
        let adj = AdjacencyTable::from_map(&RkmMap {
            codename: "train-test".to_owned(),
            display_name: "Train Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });
        let mut game = Game::new(
            "g-train",
            GameMode::Conquest,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "train-test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "D", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;

        let mut after = game.clone();
        after.claims.push(claim(&n1, "B", TerritoryType::Plain));
        let replay = MatchReplay {
            id: "r1".to_owned(),
            guild_id: "1".to_owned(),
            channel_id: "c1".to_owned(),
            map_codename: "train-test".to_owned(),
            map_display_name: "Train Test".to_owned(),
            mode: "Conquest".to_owned(),
            winner_name: Some("Alice".to_owned()),
            started_at: 0,
            ended_at: 0,
            allow_training_data: true,
            initial_state: game.to_legacy_save(),
            frames: vec![ReplayFrame {
                turn: 1,
                actor_id: "p1".to_owned(),
                actor_name: "Alice".to_owned(),
                summary: "Claimed B".to_owned(),
                deltas: diff_claims(&game.claims, &after.claims),
                eval_tag: None,
                attempted_targets: None,
            }],
        };
        let samples = samples_from_replay(&replay, &adj);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].winner_idx, 0);
        let weights = EvalWeights::default();
        let initial_loss = replay_loss(&samples, &weights);
        assert!(initial_loss.is_finite());
        let tuned = tune_eval_weights(weights, &samples);
        let tuned_loss = replay_loss(&samples, &tuned);
        assert!(tuned_loss.is_finite());
        assert!(tuned_loss <= initial_loss + 1e-5);
    }
}
