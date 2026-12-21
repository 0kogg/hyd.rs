use std::time::Instant;

use risk_ai::{
    analyze_transition, evaluate_fast_board, recommend_move, search_best_move_mcts, EvalWeights,
    FastBoard, FastTopology, MctsConfig,
};
use risk_core::{
    palette_preset, Game, GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
    LegacyTerritoryIdentity, StringId, TerritoryType,
};
use risk_map::{AdjacencyTable, Border, RkmMap, Territory};

fn build_grid(size: usize) -> AdjacencyTable {
    let mut vertices = Vec::with_capacity(size * size);
    let mut edges = Vec::new();
    for r in 0..size {
        for c in 0..size {
            let id = format!("{r}_{c}");
            vertices.push(Territory {
                id: id.clone(),
                nuclei: vec![],
            });
            if c + 1 < size {
                edges.push(Border {
                    from: id.clone(),
                    to: format!("{r}_{}", c + 1),
                });
            }
            if r + 1 < size {
                edges.push(Border {
                    from: id,
                    to: format!("{}_{c}", r + 1),
                });
            }
        }
    }
    AdjacencyTable::from_map(&RkmMap {
        codename: "grid10".to_owned(),
        display_name: "Grid 10x10".to_owned(),
        author: "risk-ai".to_owned(),
        vertices,
        edges,
        base_layer_png: vec![],
        text_layer_png: None,
        checksum: [0; 64],
    })
}

fn new_match(size: usize, mode: GameMode) -> (Game, String, String) {
    let mut game = Game::new(
        "arena",
        mode,
        GameConstants {
            initial_claim_amount: 3,
            ..Default::default()
        },
        palette_preset(None),
        vec![],
    )
    .expect("game");
    game.map_codename = "grid10".to_owned();
    let pal = game.palette.clone();
    game.add_player("p1", "Riskgine-MCTS").unwrap();
    game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
    game.add_player("p2", "Riskgine-Beam").unwrap();
    game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
    let n1 = game.nations[0].identifier.id.clone();
    let n2 = game.nations[1].identifier.id.clone();
    let max = size - 1;
    game.claims = vec![
        LegacyClaim {
            identifier: StringId::new(n1.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "0_0".to_owned(),
                },
                territory_type: TerritoryType::Capital,
            },
        },
        LegacyClaim {
            identifier: StringId::new(n2.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: format!("{max}_{max}"),
                },
                territory_type: TerritoryType::Capital,
            },
        },
    ];
    game.phase = GamePhase::Active;
    (game, n1, n2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("bench");

    if mode == "tune" {
        let games = args
            .get(1)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(24);
        let adj = build_grid(6);
        let topo = FastTopology::from_adjacency(&adj);
        let t0 = Instant::now();
        // Collect labeled mid-game snapshots (board, winner_is_n1).
        let mut samples: Vec<(FastBoard, f32)> = Vec::new();
        for g_idx in 0..games {
            let (mut game, n1, n2) = new_match(6, GameMode::Blitzkrieg);
            let mut boards_this_game = Vec::new();
            for turn in 0..32 {
                let actor = if (turn + g_idx).is_multiple_of(2) {
                    &n1
                } else {
                    &n2
                };
                let limit = game.allowed_claim_amount(actor, &adj) as usize;
                if limit == 0 {
                    break;
                }
                let targets = recommend_move(&game, &adj, actor, limit);
                for tid in targets {
                    game.claims
                        .retain(|c| c.territory.identity.raw_value != tid);
                    game.claims.push(LegacyClaim {
                        identifier: StringId::new(actor.as_str()),
                        territory: LegacyClaimedTerritory {
                            identity: LegacyTerritoryIdentity { raw_value: tid },
                            territory_type: TerritoryType::Plain,
                        },
                    });
                }
                let _ = game.resolve_blitzkrieg_pockets(actor, &adj);
                if turn >= 4 && turn % 2 == 0 {
                    boards_this_game.push(FastBoard::from_game_with_topology(&game, &topo));
                }
                let c1 = game.claims.iter().filter(|c| c.identifier.id == n1).count();
                let c2 = game.claims.iter().filter(|c| c.identifier.id == n2).count();
                if c1 == 0 || c2 == 0 {
                    break;
                }
            }
            let c1 = game.claims.iter().filter(|c| c.identifier.id == n1).count();
            let c2 = game.claims.iter().filter(|c| c.identifier.id == n2).count();
            let outcome = if c1 > c2 {
                1.0
            } else if c2 > c1 {
                0.0
            } else {
                0.5
            };
            for b in boards_this_game {
                samples.push((b, outcome));
            }
        }
        let loss_fn = |w: &EvalWeights| -> f32 {
            let mut sum = 0.0f32;
            for (b, y) in &samples {
                let d = evaluate_fast_board(b, w, 0) - evaluate_fast_board(b, w, 1);
                let pred = 1.0 / (1.0 + (-d / 4.0).exp());
                sum += (pred - y) * (pred - y);
            }
            sum / samples.len().max(1) as f32
        };
        let mut weights = EvalWeights::default();
        let initial_loss = loss_fn(&weights);
        let mut best_loss = initial_loss;
        for step in [0.15f32, 0.05] {
            for idx in 0..4 {
                for dir in [-1.0f32, 1.0] {
                    let mut cand = weights;
                    match idx {
                        0 => {
                            cand.claim_breakpoint =
                                (cand.claim_breakpoint + dir * step * 4.0).max(0.2)
                        }
                        1 => cand.interior = (cand.interior + dir * step).max(0.0),
                        2 => cand.frontier = (cand.frontier + dir * step).max(0.0),
                        _ => cand.growth_reach = (cand.growth_reach + dir * step).max(0.0),
                    }
                    let l = loss_fn(&cand);
                    if l < best_loss {
                        best_loss = l;
                        weights = cand;
                    }
                }
            }
        }
        println!(
            "Riskgine Texel tune ({games} games, {} samples in {:.2}s): loss {initial_loss:.4} -> {best_loss:.4}",
            samples.len(),
            t0.elapsed().as_secs_f64()
        );
        println!("Tuned weights: {weights:?}");
        return;
    }

    if mode == "arena" {
        let games = args
            .get(1)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(6);
        let adj = build_grid(6);
        let mut mcts_wins = 0usize;
        let mut beam_wins = 0usize;
        let mut draws = 0usize;
        let t0 = Instant::now();
        let cfg = MctsConfig {
            budget_ms: 25,
            max_iterations: 24,
            rollout_plies: 3,
            exploration: 1.15,
        };
        for g_idx in 0..games {
            let (mut game, n1, n2) = new_match(6, GameMode::Blitzkrieg);
            for turn in 0..40 {
                let actor = if (turn + g_idx).is_multiple_of(2) {
                    &n1
                } else {
                    &n2
                };
                let limit = game.allowed_claim_amount(actor, &adj) as usize;
                if limit == 0 {
                    break;
                }
                let targets = if actor == &n1 {
                    search_best_move_mcts(&game, &adj, actor, limit, cfg).best_targets
                } else {
                    recommend_move(&game, &adj, actor, limit)
                };
                for tid in targets {
                    game.claims
                        .retain(|c| c.territory.identity.raw_value != tid);
                    game.claims.push(LegacyClaim {
                        identifier: StringId::new(actor.as_str()),
                        territory: LegacyClaimedTerritory {
                            identity: LegacyTerritoryIdentity { raw_value: tid },
                            territory_type: TerritoryType::Plain,
                        },
                    });
                }
                let _ = game.resolve_blitzkrieg_pockets(actor, &adj);
                let c1 = game.claims.iter().filter(|c| c.identifier.id == n1).count();
                let c2 = game.claims.iter().filter(|c| c.identifier.id == n2).count();
                if c1 == 0 || c2 == 0 {
                    break;
                }
            }
            let c1 = game.claims.iter().filter(|c| c.identifier.id == n1).count();
            let c2 = game.claims.iter().filter(|c| c.identifier.id == n2).count();
            if c1 > c2 {
                mcts_wins += 1;
            } else if c2 > c1 {
                beam_wins += 1;
            } else {
                draws += 1;
            }
        }
        println!(
            "Riskgine Arena ({games} games in {:.2}s): MCTS {mcts_wins} - Beam {beam_wins} - Draws {draws}",
            t0.elapsed().as_secs_f64()
        );
        return;
    }

    let adj = build_grid(10);
    let (game, n1, _) = new_match(10, GameMode::Conquest);
    let topo = FastTopology::from_adjacency(&adj);
    let mut after = game.clone();
    let t0 = Instant::now();
    let recs = recommend_move(&game, &adj, &n1, 4);
    for tid in &recs {
        after.claims.push(LegacyClaim {
            identifier: StringId::new(n1.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.clone(),
                },
                territory_type: TerritoryType::Plain,
            },
        });
    }
    let iterations = 50usize;
    for _ in 0..iterations {
        let _ = FastBoard::from_game_with_topology(&game, &topo);
        let _ = analyze_transition(&game, &after, &adj, &n1, "Riskgine");
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Riskgine v5 bench: {iterations} full analyses on 100-tile grid in {elapsed_ms:.2} ms ({:.2} ms/move)",
        elapsed_ms / iterations as f64
    );
    let mcts = search_best_move_mcts(&game, &adj, &n1, 4, MctsConfig::default());
    println!(
        "MCTS ({} iters, {} TT hits): {}",
        mcts.iterations,
        mcts.tt_hits,
        mcts.best_targets.join(", ")
    );
}
