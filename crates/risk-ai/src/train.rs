use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use risk_map::AdjacencyTable;
use risk_storage::{reconstruct_game_at, MatchReplay};

use crate::{
    evaluate_fast_board_linear, EvalWeights, FastBoard, WeightsArtifact, EVALUATOR_VERSION,
    RISKGINE_VERSION, WEIGHTS_SCHEMA_VERSION,
};

pub const WEIGHTS_REL_PATH: &str = "res/config/riskgine/weights.json";
pub const MIN_TRAINING_REPLAYS: usize = 1;
pub const MIN_TRAINING_POSITIONS: usize = 4;
const MOVE_LOSS_WEIGHT: f32 = 0.35;

/// One labeled position extracted from a consented finished replay.
#[derive(Clone, Debug)]
pub struct ReplaySample {
    pub board: FastBoard,
    pub winner_idx: usize,
}

/// One labeled played turn extracted from a consented finished replay.
#[derive(Clone, Debug)]
pub struct MoveSample {
    pub before: FastBoard,
    pub after: FastBoard,
    pub before_actor_idx: usize,
    pub after_actor_idx: usize,
    pub won: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ReplayTrainingData {
    pub positions: Vec<ReplaySample>,
    pub moves: Vec<MoveSample>,
}

/// Full summary of a local training run.
#[derive(Clone, Debug)]
pub struct TrainOutcome {
    pub replays_used: usize,
    pub replays_skipped: usize,
    pub positions: usize,
    pub move_samples: usize,
    pub train_loss_before: f32,
    pub train_loss_after: f32,
    pub validation_loss_before: f32,
    pub validation_loss_after: f32,
    pub improved: bool,
    pub applied: bool,
    pub artifact_path: Option<PathBuf>,
    pub weights: EvalWeights,
    pub nnue_trained: bool,
    pub nnue_validation_loss: Option<f32>,
}

/// Extracts both position labels and move-quality labels from one finished replay.
pub fn extract_replay_training_data(
    replay: &MatchReplay,
    adjacency: &AdjacencyTable,
) -> ReplayTrainingData {
    let mut out = ReplayTrainingData::default();
    let Some(winner_name) = replay.winner_name.as_deref() else {
        return out;
    };
    let Ok(final_game) = reconstruct_game_at(replay, replay.frames.len()) else {
        return out;
    };
    let Some(winner_player_id) = final_game
        .players
        .iter()
        .find(|p| p.name == winner_name)
        .map(|p| p.identifier.id.clone())
    else {
        return out;
    };
    let Some(winner_nation_id) = final_game
        .nation_by_leader(&winner_player_id)
        .map(|n| n.identifier.id.clone())
    else {
        return out;
    };

    for frame_idx in 0..replay.frames.len() {
        let Ok(game) = reconstruct_game_at(replay, frame_idx) else {
            continue;
        };
        let board = FastBoard::from_game(&game, adjacency);
        if let Some(winner_idx) = board.nation_index(&winner_nation_id) {
            let alive = (0..board.nation_ids.len())
                .filter(|&ni| board.territory_count(ni) > 0)
                .count();
            if alive >= 2 && board.territory_count(winner_idx) > 0 {
                out.positions.push(ReplaySample {
                    board: board.clone(),
                    winner_idx,
                });
            }
        }

        let frame = &replay.frames[frame_idx];
        if frame.deltas.is_empty() {
            continue;
        }
        let Some(actor_nation_id) = game
            .nation_by_leader(&frame.actor_id)
            .map(|n| n.identifier.id.clone())
        else {
            continue;
        };
        let Ok(after_game) = reconstruct_game_at(replay, frame_idx + 1) else {
            continue;
        };
        let after_board = FastBoard::from_game(&after_game, adjacency);
        let (Some(before_actor_idx), Some(after_actor_idx)) = (
            board.nation_index(&actor_nation_id),
            after_board.nation_index(&actor_nation_id),
        ) else {
            continue;
        };
        out.moves.push(MoveSample {
            before: board,
            after: after_board,
            before_actor_idx,
            after_actor_idx,
            won: actor_nation_id == winner_nation_id,
        });
    }
    out
}

/// Backwards-compatible position-only extractor.
pub fn samples_from_replay(replay: &MatchReplay, adjacency: &AdjacencyTable) -> Vec<ReplaySample> {
    extract_replay_training_data(replay, adjacency).positions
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
        for (ni, score_slot) in scores.iter_mut().enumerate() {
            if board.territory_count(ni) > 0 {
                *score_slot = evaluate_fast_board_linear(board, weights, ni);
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

/// Outcome-aligned move-quality loss: moves by eventual winners should have positive eval delta.
pub fn move_quality_loss(samples: &[MoveSample], weights: &EvalWeights) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut loss = 0.0f64;
    for sample in samples {
        let before = evaluate_fast_board_linear(&sample.before, weights, sample.before_actor_idx);
        let after = evaluate_fast_board_linear(&sample.after, weights, sample.after_actor_idx);
        let y = if sample.won { 1.0 } else { 0.0 };
        let pred = 1.0 / (1.0 + (-(after - before) / 2.0).exp());
        loss += ((pred - y) as f64).powi(2);
    }
    (loss / samples.len() as f64) as f32
}

/// Combined trainer loss over winner positions and played-move quality.
pub fn combined_loss(
    positions: &[ReplaySample],
    moves: &[MoveSample],
    weights: &EvalWeights,
) -> f32 {
    match (positions.is_empty(), moves.is_empty()) {
        (true, true) => 0.0,
        (false, true) => replay_loss(positions, weights),
        (true, false) => move_quality_loss(moves, weights),
        (false, false) => {
            replay_loss(positions, weights) + MOVE_LOSS_WEIGHT * move_quality_loss(moves, weights)
        }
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
        9 => &mut weights.campaign_income,
        10 => &mut weights.capital_defense,
        11 => &mut weights.chokepoint,
        12 => &mut weights.contested_reach,
        13 => &mut weights.border_pressure,
        _ => &mut weights.weak_enemy_bonus,
    }
}

fn clamp_weight(idx: usize, value: f32) -> f32 {
    match idx {
        0 => value.clamp(0.05, 5.0),
        2 => value.clamp(0.05, 10.0),
        1 | 6 | 7 | 10 => value.clamp(0.0, 6.0),
        _ => value.clamp(0.0, 4.0),
    }
}

/// Coordinate-descent trainer over replay-extracted positions and move samples.
pub fn tune_eval_weights_with_moves(
    mut weights: EvalWeights,
    positions: &[ReplaySample],
    moves: &[MoveSample],
) -> EvalWeights {
    if positions.is_empty() && moves.is_empty() {
        return weights;
    }
    let mut best_loss = combined_loss(positions, moves, &weights);
    for step in [0.15f32, 0.05, 0.02] {
        for idx in 0..15 {
            for dir in [-1.0f32, 1.0] {
                let mut candidate = weights;
                let next = clamp_weight(idx, *weight_slot(&mut candidate, idx) + dir * step);
                *weight_slot(&mut candidate, idx) = next;
                let loss = combined_loss(positions, moves, &candidate);
                if loss + 1e-6 < best_loss {
                    best_loss = loss;
                    weights = candidate;
                }
            }
        }
    }
    weights
}

/// Backwards-compatible position-only trainer wrapper.
pub fn tune_eval_weights(weights: EvalWeights, samples: &[ReplaySample]) -> EvalWeights {
    tune_eval_weights_with_moves(weights, samples, &[])
}

/// Saves a weights-only JSON artifact locally (no replay or player data).
pub fn save_weights_artifact(path: &Path, artifact: &WeightsArtifact) -> Result<(), String> {
    artifact.validate()?;
    risk_storage::write_json_atomic(path, artifact).map_err(|e| e.to_string())
}

/// Loads and validates a weights artifact from disk.
pub fn load_weights_artifact(path: &Path) -> Result<WeightsArtifact, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    let artifact: WeightsArtifact = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    artifact.validate()?;
    Ok(artifact)
}

fn load_adjacency(paths: &risk_storage::DataPaths, map_codename: &str) -> Option<AdjacencyTable> {
    let bytes = std::fs::read(paths.find_map_file(map_codename)).ok()?;
    match risk_map::decode_any_map(&bytes).ok()? {
        risk_map::AnyMap::Rkm(rkm) => Some(AdjacencyTable::from_map(&rkm)),
        risk_map::AnyMap::Rsm(rsm) => Some(AdjacencyTable::from_map(&rsm.to_rkm_map())),
    }
}

/// Runs the complete local replay trainer. Only consented replays are read.
/// When `apply` is true and validation improves, writes the weights-only artifact to
/// `<data-root>/res/config/riskgine/weights.json`.
pub fn train_from_paths(
    paths: &risk_storage::DataPaths,
    apply: bool,
) -> Result<TrainOutcome, String> {
    let replays = risk_storage::load_training_replays(paths);
    if replays.len() < MIN_TRAINING_REPLAYS {
        return Err(format!(
            "Not enough opted-in replays found under {}. Need at least {}.",
            paths.replays_dir().display(),
            MIN_TRAINING_REPLAYS
        ));
    }

    let mut adjacency_cache: HashMap<String, Option<AdjacencyTable>> = HashMap::new();
    let mut train_pos = Vec::new();
    let mut train_moves = Vec::new();
    let mut val_pos = Vec::new();
    let mut val_moves = Vec::new();
    let mut replays_used = 0usize;
    let mut replays_skipped = 0usize;
    let replay_count = replays.len();

    for (idx, replay) in replays.iter().enumerate() {
        let adj = adjacency_cache
            .entry(replay.map_codename.clone())
            .or_insert_with(|| load_adjacency(paths, &replay.map_codename));
        let Some(adj) = adj.as_ref() else {
            replays_skipped += 1;
            continue;
        };
        let data = extract_replay_training_data(replay, adj);
        if data.positions.is_empty() && data.moves.is_empty() {
            replays_skipped += 1;
            continue;
        }
        replays_used += 1;
        let is_val =
            replay_count >= 2 && (idx % 5 == 4 || (replay_count < 5 && idx + 1 == replay_count));
        if is_val {
            val_pos.extend(data.positions);
            val_moves.extend(data.moves);
        } else {
            train_pos.extend(data.positions);
            train_moves.extend(data.moves);
        }
    }

    if train_pos.is_empty() && train_moves.is_empty() {
        return Err("No usable opted-in dev-era replay positions found.".to_owned());
    }
    let total_positions = train_pos.len() + val_pos.len();
    let total_moves = train_moves.len() + val_moves.len();
    if total_positions + total_moves < MIN_TRAINING_POSITIONS {
        return Err(format!(
            "Not enough training positions ({} found, need at least {}).",
            total_positions + total_moves,
            MIN_TRAINING_POSITIONS
        ));
    }

    let baseline = EvalWeights::default();
    let train_loss_before = combined_loss(&train_pos, &train_moves, &baseline);
    let has_val = !val_pos.is_empty() || !val_moves.is_empty();
    let validation_loss_before = if has_val {
        combined_loss(&val_pos, &val_moves, &baseline)
    } else {
        train_loss_before
    };

    let tuned = tune_eval_weights_with_moves(baseline, &train_pos, &train_moves);
    let train_loss_after = combined_loss(&train_pos, &train_moves, &tuned);
    let validation_loss_after = if has_val {
        combined_loss(&val_pos, &val_moves, &tuned)
    } else {
        train_loss_after
    };

    let improved = validation_loss_after + 1e-6 < validation_loss_before;
    // Train the optional tiny nonlinear residual network on the same consented positions.
    let nnue_eval_positions = if !val_pos.is_empty() {
        &val_pos
    } else {
        &train_pos
    };
    let nnue_candidate = if train_pos.is_empty() {
        None
    } else {
        crate::nnue::train_nnue_network(&train_pos, &tuned)
    };
    let nnue_validation_loss = nnue_candidate
        .as_ref()
        .map(|net| crate::nnue::nnue_position_loss(nnue_eval_positions, &tuned, net));
    let nnue_validated = match &nnue_candidate {
        Some(net) => {
            let linear_val = crate::train::replay_loss(nnue_eval_positions, &tuned);
            crate::nnue::nnue_position_loss(nnue_eval_positions, &tuned, net) + 1e-6 < linear_val
        }
        None => false,
    };
    let nnue = nnue_candidate.map(|mut net| {
        net.enabled = nnue_validated;
        net
    });
    let nnue_trained = nnue.is_some();
    let trained_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let artifact = WeightsArtifact {
        schema_version: WEIGHTS_SCHEMA_VERSION,
        engine_version: RISKGINE_VERSION.to_owned(),
        evaluator_version: EVALUATOR_VERSION,
        trained_at,
        matches: replays_used,
        positions: total_positions,
        move_samples: total_moves,
        train_loss: train_loss_after,
        validation_loss: validation_loss_after,
        weights: tuned,
        nnue,
    };
    artifact.validate()?;

    let mut artifact_path = None;
    let mut applied = false;
    if apply && improved {
        let path = paths.riskgine_weights_file();
        save_weights_artifact(&path, &artifact)?;
        artifact_path = Some(path);
        applied = true;
    }

    Ok(TrainOutcome {
        replays_used,
        replays_skipped,
        positions: total_positions,
        move_samples: total_moves,
        train_loss_before,
        train_loss_after,
        validation_loss_before,
        validation_loss_after,
        improved,
        applied,
        artifact_path,
        weights: tuned,
        nnue_trained,
        nnue_validation_loss,
    })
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

    fn test_map() -> RkmMap {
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
        RkmMap {
            codename: "train-test".to_owned(),
            display_name: "Train Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        }
    }

    fn test_adj() -> AdjacencyTable {
        AdjacencyTable::from_map(&test_map())
    }

    fn test_replay() -> MatchReplay {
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
        MatchReplay {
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
        }
    }

    #[test]
    fn empty_replay_samples_are_noops() {
        let weights = EvalWeights::default();
        assert_eq!(replay_loss(&[], &weights), 0.0);
        assert_eq!(move_quality_loss(&[], &weights), 0.0);
        let tuned = tune_eval_weights(weights, &[]);
        assert_eq!(tuned, weights);
    }

    #[test]
    fn extracts_labeled_positions_and_moves_and_tunes_finite_loss() {
        let adj = test_adj();
        let replay = test_replay();
        let data = extract_replay_training_data(&replay, &adj);
        assert_eq!(data.positions.len(), 1);
        assert_eq!(data.positions[0].winner_idx, 0);
        assert_eq!(data.moves.len(), 1);
        assert!(data.moves[0].won);
        let weights = EvalWeights::default();
        let initial_loss = combined_loss(&data.positions, &data.moves, &weights);
        assert!(initial_loss.is_finite());
        let tuned = tune_eval_weights_with_moves(weights, &data.positions, &data.moves);
        let tuned_loss = combined_loss(&data.positions, &data.moves, &tuned);
        assert!(tuned_loss.is_finite());
        assert!(tuned_loss <= initial_loss + 1e-5);
    }

    #[test]
    fn weights_artifact_validates_and_roundtrips() {
        let artifact = WeightsArtifact {
            schema_version: WEIGHTS_SCHEMA_VERSION,
            engine_version: RISKGINE_VERSION.to_owned(),
            evaluator_version: EVALUATOR_VERSION,
            trained_at: 42,
            matches: 2,
            positions: 10,
            move_samples: 8,
            train_loss: 0.4,
            validation_loss: 0.5,
            weights: EvalWeights::default(),
            nnue: None,
        };
        artifact.validate().unwrap();
        let encoded = serde_json::to_vec(&artifact).unwrap();
        let decoded: WeightsArtifact = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, artifact);
    }

    #[test]
    fn v7_ten_field_artifact_migrates_with_defaults_and_schema() {
        let legacy = r#"{
            "engineVersion": "v7",
            "evaluatorVersion": 70,
            "trainedAt": 0,
            "matches": 0,
            "positions": 0,
            "moveSamples": 0,
            "trainLoss": 0.0,
            "validationLoss": 0.0,
            "weights": {
                "territory": 1.0,
                "claimsPerTurn": 0.75,
                "claimBreakpoint": 2.0,
                "interior": 0.45,
                "frontier": 0.12,
                "growthReach": 0.25,
                "componentPenalty": 0.65,
                "supplyPenalty": 1.5,
                "counterThreat": 0.35,
                "campaignIncome": 0.22
            }
        }"#;
        let artifact: WeightsArtifact = serde_json::from_str(legacy).unwrap();
        assert_eq!(artifact.schema_version, 1);
        assert!(artifact.validate().is_ok());
        let defaults = EvalWeights::default();
        assert_eq!(artifact.weights.capital_defense, defaults.capital_defense);
        assert_eq!(artifact.weights.chokepoint, defaults.chokepoint);
        assert_eq!(artifact.weights.contested_reach, defaults.contested_reach);
        assert_eq!(artifact.weights.border_pressure, defaults.border_pressure);
        assert_eq!(artifact.weights.weak_enemy_bonus, defaults.weak_enemy_bonus);
        assert!(artifact.nnue.is_none());
    }

    #[test]
    fn train_from_paths_excludes_opted_out_and_writes_weights_only() {
        use risk_storage::{save_replay, write_json_atomic, DataPaths, ServerConfig};

        let base = std::env::temp_dir().join(format!(
            "riskgine_train_paths_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = DataPaths::new(&base);
        std::fs::create_dir_all(paths.maps_dir()).unwrap();
        std::fs::write(
            paths.map_file("train-test"),
            risk_map::encode_rkm(&test_map()).unwrap(),
        )
        .unwrap();

        let opted_in = test_replay();
        save_replay(&paths, &opted_in).unwrap();
        let mut opted_in_b = test_replay();
        opted_in_b.id = "r1b".to_owned();
        save_replay(&paths, &opted_in_b).unwrap();

        let opted_out_cfg = ServerConfig {
            allow_training_data: false,
            ..ServerConfig::default_for(2)
        };
        write_json_atomic(&paths.server_config_file(2), &opted_out_cfg).unwrap();
        let mut opted_out = test_replay();
        opted_out.id = "r2".to_owned();
        opted_out.guild_id = "2".to_owned();
        opted_out.allow_training_data = false;
        save_replay(&paths, &opted_out).unwrap();

        // Both replay files exist, but only the opted-in guild's replays are used.
        assert_eq!(risk_storage::load_training_replays(&paths).len(), 2);
        let outcome = train_from_paths(&paths, true).unwrap();
        assert_eq!(outcome.replays_used, 2);
        assert_eq!(outcome.replays_skipped, 0);
        assert_eq!(outcome.positions, 2);
        assert_eq!(outcome.move_samples, 2);
        assert_eq!(outcome.applied, outcome.improved);
        if outcome.applied {
            let path = paths.riskgine_weights_file();
            let raw = std::fs::read_to_string(&path).unwrap();
            assert!(!raw.contains("Alice"));
            assert!(!raw.contains("winner"));
            let saved = load_weights_artifact(&path).unwrap();
            assert_eq!(saved.matches, 2);
            assert_eq!(saved.engine_version, RISKGINE_VERSION);
            assert_eq!(saved.evaluator_version, EVALUATOR_VERSION);
            assert_eq!(saved.schema_version, WEIGHTS_SCHEMA_VERSION);
            assert!(outcome.nnue_trained);
            assert!(outcome.nnue_validation_loss.is_some());
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
