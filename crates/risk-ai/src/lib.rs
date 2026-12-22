pub mod board;
pub mod calibration;
pub mod dice_lut;
pub mod eval;
pub mod mcts;
pub mod nnue;
pub mod search;
pub mod train;

pub use board::{
    splitmix64, Bitset, CampaignCache, EvalKey, EvalState, FastBoard, FastTopology,
    EVALUATOR_VERSION,
};
pub use calibration::{
    calibrate_and_save, calibrate_local, load_cached_calibration, load_or_calibrate,
    measure_local_hardware, save_calibration, CalibrationMeasurement, CalibrationProfile,
    CALIBRATION_SCHEMA_VERSION, REFERENCE_EVALS_PER_SEC,
};
pub use dice_lut::win_probability;
pub use eval::{
    embedded_weights_artifact, evaluate_board, evaluate_board_with_weights, evaluate_fast_board,
    evaluate_fast_board_linear, evaluate_fast_board_with_campaign, extract_nnue_features,
    extract_nnue_features_with_campaign, linear_score_nation, score_nation_core,
    score_nation_linear_with_cache, score_nation_with_cache, EvalResult, EvalWeights,
    WeightsArtifact, WEIGHTS_SCHEMA_VERSION,
};
pub use mcts::{
    search_best_move_mcts, search_best_move_mcts_with_arc,
    search_best_move_mcts_with_arc_and_workspace, search_best_move_mcts_with_topology,
    solve_endgame_if_small, MctsConfig, MctsResult, MctsWorkspace,
};
pub use nnue::{
    evaluate_fast_board_nnue_fallback, nnue_features_for, nnue_position_loss,
    score_nnue_with_network, train_nnue_network, NnueNetwork, NNUE_DEFAULT_HIDDEN,
    NNUE_FEATURE_COUNT, NNUE_SCHEMA_VERSION,
};
pub use search::{
    accuracy_from_avg_loss, analyze_campaign_action_with_arc,
    analyze_campaign_action_with_topology, analyze_transition, analyze_transition_with_arc,
    analyze_transition_with_attempts, analyze_transition_with_topology, enemy_best_response_loss,
    exact_expected_delta_for_targets, format_eval_badge, format_win_bar, recommend_move,
    recommend_move_beam_all, recommend_move_with_board, MoveAnalysis, MoveGrade,
};

/// Riskgine engine version label shown in embeds and CLI output.
pub const RISKGINE_VERSION: &str = "v7.1";

/// Small-print disclaimer shown on Riskgine analysis embeds.
pub const RISKGINE_FINEPRINT: &str = "Please don't rage, it might be inaccurate";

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
            codename: "ai-test".to_owned(),
            display_name: "AI Test".to_owned(),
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

    #[test]
    fn exact_dice_lut_matches_sanity_bounds() {
        // Equal d6 vs d6 has ties going to defender, so attacker wins < 50%.
        let p_eq = win_probability(1, 6, 1, 6);
        assert!((p_eq - (15.0 / 36.0)).abs() < 1e-9);
        // Stronger attacker (3d8 vs 1d6) wins ~83%.
        let p_strong = win_probability(3, 8, 1, 6);
        assert!(p_strong > 0.80 && p_strong < 0.90);
        // Zero dice edge cases.
        assert_eq!(win_probability(0, 8, 1, 6), 0.0);
        assert_eq!(win_probability(1, 8, 0, 6), 1.0);
    }

    #[test]
    fn riskgine_evaluates_recommends_and_grades_moves() {
        let adj = test_adj();
        let mut before = Game::new(
            "g-ai",
            GameMode::Conquest,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = before.palette.clone();
        before.map_codename = "ai-test".to_owned();
        before.add_player("p1", "Alice").unwrap();
        before
            .create_nation(&pal.sorted_color_set[0], "p1")
            .unwrap();
        before.add_player("p2", "Bob").unwrap();
        before
            .create_nation(&pal.sorted_color_set[1], "p2")
            .unwrap();
        let n1 = before.nations[0].identifier.id.clone();
        let n2 = before.nations[1].identifier.id.clone();
        before.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "D", TerritoryType::Capital),
        ];
        before.phase = GamePhase::Active;

        let board = FastBoard::from_game(&before, &adj);
        assert_ne!(board.hash, 0);
        let recs = recommend_move(&before, &adj, &n1, 1);
        assert_eq!(recs, vec!["B".to_owned()]);

        let mut after = before.clone();
        after.claims.push(claim(&n1, "B", TerritoryType::Plain));
        after.claims.push(claim(&n1, "C", TerritoryType::Plain));

        let analysis = analyze_transition(&before, &after, &adj, &n1, "Alice (@alice)");
        assert!(analysis.eval_delta > 0.0);
        assert!(analysis.after_win_prob > analysis.before_win_prob);
        assert!(analysis.commentary.contains("Alice (@alice)"));
    }

    #[test]
    fn riskgine_v1_2_catches_missed_capital_and_blitzkrieg_snake() {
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
            codename: "blitz-ai".to_owned(),
            display_name: "Blitz AI".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });

        let mut game = Game::new(
            "g-b",
            GameMode::Blitzkrieg,
            GameConstants {
                initial_claim_amount: 3,
                ..Default::default()
            },
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "blitz-ai".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "B", TerritoryType::Plain),
            claim(&n2, "C", TerritoryType::Plain),
            claim(&n2, "D", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;

        // Blitzkrieg snake recommender finds full B -> C -> D chain.
        let recs = recommend_move(&game, &adj, &n1, 3);
        assert_eq!(recs, vec!["B", "C", "D"]);

        // Passing (doing nothing when a 3-tile snake is available) grades as Blunder with Best line.
        let analysis = analyze_transition(&game, &game, &adj, &n1, "Alice (@alice)");
        assert!(matches!(
            analysis.grade,
            MoveGrade::Inaccuracy | MoveGrade::Blunder
        ));
        assert!(analysis.ev_loss > 1.8);
        assert!(analysis.commentary.contains("Best line:"));

        // Supply cut detection: capturing B disconnects C from D (capital).
        let fb = FastBoard::from_game(&game, &adj);
        let idx_c = fb.id_to_idx()["C"];
        assert_eq!(fb.supply_cut_count(idx_c), 1);

        // Win bar formatting produces exact width.
        let bar = format_win_bar(0.5, 10);
        assert_eq!(bar.chars().count(), 10);

        // Accuracy curve monotonicity.
        assert_eq!(accuracy_from_avg_loss(0.0).round() as i32, 100);
        assert!(accuracy_from_avg_loss(1.0) > accuracy_from_avg_loss(3.0));

        // MCTS search completes cleanly and returns a valid non-empty move.
        let mcts = search_best_move_mcts(
            &game,
            &adj,
            &n1,
            3,
            MctsConfig {
                budget_ms: 40,
                max_iterations: 16,
                rollout_plies: 2,
                exploration: 1.15,
                tt_entries: 2048,
            },
        );
        assert!(mcts.iterations >= 1);
        assert!(!mcts.best_targets.is_empty());
    }

    #[test]
    fn v5_correctness_eval_key_apply_undo_tarjan_and_allies() {
        let vertices = ["A", "B", "C", "D", "E"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = [("A", "B"), ("B", "C"), ("C", "D"), ("D", "E")]
            .into_iter()
            .map(|(a, b)| Border {
                from: a.to_owned(),
                to: b.to_owned(),
            })
            .collect();
        let adj = AdjacencyTable::from_map(&RkmMap {
            codename: "v5-test".to_owned(),
            display_name: "V5 Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });

        let mut game = Game::new(
            "g-v5",
            GameMode::Conquest,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![risk_core::LegacyFeatureFlag {
                feature: risk_core::Feature::Alliances,
                enabled: true,
            }],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "v5-test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        game.add_player("p3", "Charlie").unwrap();
        game.create_nation(&pal.sorted_color_set[2], "p3").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        let n3 = game.nations[2].identifier.id.clone();

        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "B", TerritoryType::Capital),
            claim(&n2, "C", TerritoryType::Plain),
            claim(&n3, "D", TerritoryType::Plain),
            claim(&n3, "E", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;
        // Alice and Bob are mutual allies -> Alice can transit B,C to hit D, never B or C.
        game.ally(&n1, &n2).unwrap();
        game.ally(&n2, &n1).unwrap();

        let mut fb = FastBoard::from_game(&game, &adj);
        let idx_b = fb.id_to_idx()["B"];
        let idx_c = fb.id_to_idx()["C"];
        let idx_d = fb.id_to_idx()["D"];

        // EvalKey isolates perspective.
        assert_ne!(fb.eval_key(0), fb.eval_key(1));

        // Legal frontier respects mutual alliance + Allied Right of Passage.
        let frontier = fb.legal_frontier(0);
        assert!(frontier.contains(&idx_d));
        assert!(!frontier.contains(&idx_b));
        assert!(!frontier.contains(&idx_c));
        assert_eq!(fb.attack_win_prob(0, idx_b), 0.0);

        // apply_claim / undo_claim restores exact state and Zobrist hash.
        let orig_hash = fb.hash;
        let orig_owner = fb.owner.clone();
        let orig_caps = fb.is_capital.clone();
        let mut undo = Vec::new();
        fb.apply_capture_with_rules(idx_d, 0, &mut undo);
        assert_ne!(fb.hash, orig_hash);
        fb.rollback_to(&mut undo, 0);
        assert_eq!(fb.hash, orig_hash);
        assert_eq!(fb.owner, orig_owner);
        assert_eq!(fb.is_capital, orig_caps);

        // Fast and full evaluators agree exactly on non-Campaign boards.
        let full = evaluate_board(&fb, &game, &adj).score_for(&fb, &n1);
        let fast = evaluate_fast_board(&fb, &EvalWeights::default(), 0);
        assert!((full - fast).abs() < 1e-4, "full={full} vs fast={fast}");

        // Tarjan articulation point finds D when Charlie holds C-D-E.
        let mut fb_ap = fb.clone();
        fb_ap.apply_claim(idx_c, Some(2), false);
        let ap = fb_ap.articulation_points(2);
        assert!(ap[idx_d]);

        // Unbiased SplitMix64 RNG produces distinct values starting from small/zero seeds.
        assert_ne!(splitmix64(0), splitmix64(1));
        assert_ne!(splitmix64(1), splitmix64(2));

        // Campaign side-action analysis never suggests /claim targets or missed captures.
        let topo = FastTopology::from_adjacency(&adj);
        let camp = analyze_campaign_action_with_topology(&game, &game, &topo, &adj, &n1, "Alice");
        assert!(camp.suggested_targets.is_empty());
        assert!(!camp.commentary.contains("Best line:"));
        assert!(!camp.tags.contains(&"Missed high-odds capture"));
    }

    #[test]
    fn v6_randomized_invariants_eval_state_bitset_and_allied_supply() {
        // 1. Stack Bitset correctness both inline (<=320) and heap fallback (>320).
        let mut small = Bitset::new(303);
        small.set(0);
        small.set(63);
        small.set(302);
        assert!(small.contains(0) && small.contains(63) && small.contains(302));
        assert!(!small.contains(64));
        assert_eq!(small.count_ones(), 3);
        let mut large = Bitset::new(400);
        large.set(399);
        assert!(large.contains(399));
        assert_eq!(large.count_ones(), 1);

        // 2. Randomized stress fuzz: apply_capture_with_rules / rollback_to preserves exact
        //    owner, capital flags, Zobrist hash, and incremental EvalState on every step!
        let vertices = ["A", "B", "C", "D", "E", "F"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = [
            ("A", "B"),
            ("B", "C"),
            ("C", "D"),
            ("D", "E"),
            ("E", "F"),
            ("B", "D"),
        ]
        .into_iter()
        .map(|(a, b)| Border {
            from: a.to_owned(),
            to: b.to_owned(),
        })
        .collect();
        let adj = AdjacencyTable::from_map(&RkmMap {
            codename: "v6-fuzz".to_owned(),
            display_name: "V6 Fuzz".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });
        let mut game = Game::new(
            "g-v6",
            GameMode::Conquest,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![risk_core::LegacyFeatureFlag {
                feature: risk_core::Feature::Alliances,
                enabled: true,
            }],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "v6-fuzz".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        game.add_player("p3", "Charlie").unwrap();
        game.create_nation(&pal.sorted_color_set[2], "p3").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        let n3 = game.nations[2].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "B", TerritoryType::Capital),
            claim(&n2, "C", TerritoryType::Plain),
            claim(&n1, "D", TerritoryType::Plain),
            claim(&n3, "E", TerritoryType::Plain),
            claim(&n3, "F", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;
        game.ally(&n1, &n2).unwrap();
        game.ally(&n2, &n1).unwrap();

        // Allied supply transit keeps Alice's tile D supplied across Bob's B-C chain.
        let mut allies = std::collections::BTreeSet::new();
        allies.insert(n2.clone());
        let sup =
            risk_core::compute_supply_status_with_allies(&n1, &game.claims, &adj, None, &allies);
        assert!(
            sup.supplied.contains("D"),
            "D should be supplied via ally Bob"
        );

        let mut fb = FastBoard::from_game(&game, &adj);
        let base_hash = fb.hash;
        let base_state = fb.eval_state.clone();
        let mut seed = 0xDEAD_BEEF_1234_5678u64;
        let mut undo = Vec::new();
        for _step in 0..80 {
            seed = splitmix64(seed);
            let ti = (seed as usize) % fb.num_tiles();
            seed = splitmix64(seed);
            let attacker = (seed as usize) % 3;
            let mark = undo.len();
            fb.apply_capture_with_rules(ti, attacker, &mut undo);
            assert_eq!(fb.hash, fb.compute_zobrist());
            assert_eq!(fb.eval_state, EvalState::recompute(&fb));
            if _step % 3 == 0 {
                fb.rollback_to(&mut undo, mark);
            }
        }
        fb.rollback_to(&mut undo, 0);
        assert_eq!(fb.hash, base_hash);
        assert_eq!(fb.eval_state, base_state);
    }

    fn star_adjacency(leaves: usize, enemy_tail: bool) -> AdjacencyTable {
        let mut vertices: Vec<Territory> = Vec::new();
        let mut edges: Vec<Border> = Vec::new();
        vertices.push(Territory {
            id: "C".to_owned(),
            nuclei: vec![],
        });
        for i in 0..leaves {
            let id = format!("L{i}");
            vertices.push(Territory {
                id: id.clone(),
                nuclei: vec![],
            });
            edges.push(Border {
                from: "C".to_owned(),
                to: id,
            });
        }
        if enemy_tail {
            vertices.push(Territory {
                id: "T".to_owned(),
                nuclei: vec![],
            });
            edges.push(Border {
                from: format!("L{}", leaves.saturating_sub(1)),
                to: "T".to_owned(),
            });
        }
        AdjacencyTable::from_map(&RkmMap {
            codename: "v61-star".to_owned(),
            display_name: "V6.1 Star".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        })
    }

    #[test]
    fn v7_version_fineprint_and_adaptive_expectimax_beyond_six_claims() {
        assert_eq!(RISKGINE_VERSION, "v7.1");
        assert_eq!(
            RISKGINE_FINEPRINT,
            "Please don't rage, it might be inaccurate"
        );
        assert_eq!(EVALUATOR_VERSION, 71);
        assert_eq!(WEIGHTS_SCHEMA_VERSION, 3);
        let artifact = embedded_weights_artifact();
        artifact.validate().unwrap();
        assert_eq!(artifact.engine_version, RISKGINE_VERSION);
        assert_eq!(artifact.evaluator_version, EVALUATOR_VERSION);

        let leaves = 8usize;
        let adj = star_adjacency(leaves, false);
        let mut game = Game::new(
            "g-v61-det",
            GameMode::Conquest,
            GameConstants {
                initial_claim_amount: leaves as u32,
                claim_increase_threshold: 100,
                ..Default::default()
            },
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "v61-star".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "C", TerritoryType::Capital),
            claim(&n2, "L0", TerritoryType::Plain),
        ];
        game.phase = GamePhase::Active;

        let board = FastBoard::from_game(&game, &adj);
        assert_eq!(board.claim_allowance(0), leaves);
        let frontier = board.legal_frontier(0);
        assert!(frontier.len() > 6);
        let targets: Vec<String> = frontier
            .iter()
            .skip(1)
            .take(leaves - 1)
            .map(|&ti| board.ids()[ti].clone())
            .collect();
        assert!(targets.len() > 6);
        let weights = EvalWeights::default();
        let unsup = board.unsupplied_tiles(&game, &adj);
        let mut tt = std::collections::HashMap::new();
        let base = evaluate_fast_board(&board, &weights, 0);
        let ev =
            exact_expected_delta_for_targets(&game, &board, 0, &targets, &unsup, &weights, &mut tt);
        let mut work = board.clone();
        let mut undo = Vec::new();
        for tid in &targets {
            let ti = *board.id_to_idx().get(tid).unwrap();
            work.apply_capture_with_rules(ti, 0, &mut undo);
        }
        let manual = evaluate_fast_board(&work, &weights, 0) - base;
        assert!((ev - manual).abs() < 1e-4, "ev={ev} manual={manual}");
        assert!(ev > 0.0);

        // More than 6 uncertain claims uses budgeted deterministic sampling and stays finite.
        let adj_u = star_adjacency(leaves, true);
        let mut game_u = Game::new(
            "g-v61-unc",
            GameMode::Conquest,
            GameConstants {
                initial_claim_amount: leaves as u32,
                claim_increase_threshold: 100,
                ..Default::default()
            },
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal_u = game_u.palette.clone();
        game_u.map_codename = "v61-star".to_owned();
        game_u.add_player("p1", "Alice").unwrap();
        game_u
            .create_nation(&pal_u.sorted_color_set[0], "p1")
            .unwrap();
        game_u.add_player("p2", "Bob").unwrap();
        game_u
            .create_nation(&pal_u.sorted_color_set[1], "p2")
            .unwrap();
        let a1 = game_u.nations[0].identifier.id.clone();
        let a2 = game_u.nations[1].identifier.id.clone();
        let mut claims = vec![claim(&a1, "C", TerritoryType::Capital)];
        for i in 0..leaves {
            let kind = if i + 1 == leaves {
                TerritoryType::Capital
            } else {
                TerritoryType::Plain
            };
            claims.push(claim(&a2, &format!("L{i}"), kind));
        }
        claims.push(claim(&a2, "T", TerritoryType::Plain));
        game_u.claims = claims;
        game_u.phase = GamePhase::Active;
        let board_u = FastBoard::from_game(&game_u, &adj_u);
        assert!(board_u.legal_frontier(0).len() > 6);
        let targets_u: Vec<String> = (0..leaves).map(|i| format!("L{i}")).collect();
        let unsup_u = board_u.unsupplied_tiles(&game_u, &adj_u);
        let mut tt_u = std::collections::HashMap::new();
        let ev_a = exact_expected_delta_for_targets(
            &game_u, &board_u, 0, &targets_u, &unsup_u, &weights, &mut tt_u,
        );
        let ev_b = exact_expected_delta_for_targets(
            &game_u, &board_u, 0, &targets_u, &unsup_u, &weights, &mut tt_u,
        );
        assert!(ev_a.is_finite() && ev_a > 0.0);
        assert_eq!(ev_a, ev_b);
        let recs = recommend_move(&game_u, &adj_u, &a1, 7);
        assert_eq!(recs.len(), 7);
        assert!(recs.iter().all(|tid| tid != "C"));

        // MCTS exercises the state-keyed stochastic tree when the frontier is not tiny.
        let mcts = search_best_move_mcts(
            &game_u,
            &adj_u,
            &a1,
            3,
            MctsConfig {
                budget_ms: 60,
                max_iterations: 32,
                rollout_plies: 2,
                exploration: 1.15,
                tt_entries: 2048,
            },
        );
        assert!(mcts.iterations >= 1);
        assert!(!mcts.best_targets.is_empty());
        assert!(mcts.expected_score.is_finite());
    }

    #[test]
    fn v8_mode_weights_blitzkrieg_pocket_and_enemy_reply() {
        // 1. Mode-specific weights diverge properly.
        let w_blitz = EvalWeights::for_mode(GameMode::Blitzkrieg, false);
        let w_regi = EvalWeights::for_mode(GameMode::Regicide, false);
        let w_camp = EvalWeights::for_mode(GameMode::Conquest, true);
        assert!(w_blitz.supply_penalty > w_regi.supply_penalty);
        assert!(w_regi.capital_defense > w_blitz.capital_defense);
        assert!(w_camp.campaign_income > EvalWeights::default().campaign_income);

        // 2. Blitzkrieg pocket annexation + enemy reply loss (> 0.0 when exposed!).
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
            codename: "v8-blitz".to_owned(),
            display_name: "V8 Blitz".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });
        let mut game = Game::new(
            "g-v8",
            GameMode::Blitzkrieg,
            GameConstants::default(),
            risk_core::palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "v8-blitz".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        game.claims = vec![
            claim(&n1, "A", TerritoryType::Capital),
            claim(&n2, "B", TerritoryType::Plain),
            claim(&n2, "C", TerritoryType::Plain),
            claim(&n2, "D", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;

        let fb = FastBoard::from_game(&game, &adj);
        let idx_c = fb.id_to_idx()["C"];
        assert_eq!(fb.blitzkrieg_pocket_gain(0, idx_c), 1);

        // Enemy best-response loss MUST be > 0.0 when Alice has an exposed tile Bob can take.
        let topo = FastTopology::from_adjacency(&adj);
        let mut legacy_tt = std::collections::HashMap::new();
        let drop = enemy_best_response_loss(&game, &fb, &topo, &adj, &n1, &mut legacy_tt);
        assert!(drop > 0.0, "expected positive enemy reply drop, got {drop}");

        // Regression test: MCTS in Blitzkrieg must NOT truncate to the 1-tile initial frontier.
        let mcts_blitz = search_best_move_mcts(&game, &adj, &n1, 3, MctsConfig::default());
        assert_eq!(
            mcts_blitz.best_targets,
            vec!["B", "C", "D"],
            "MCTS must return full Blitzkrieg snake instead of fixed-frontier subset"
        );
    }
}
