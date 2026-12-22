use std::sync::Arc;
use std::time::Instant;

use risk_ai::{
    analyze_transition, evaluate_board, evaluate_fast_board, recommend_move, search_best_move_mcts,
    splitmix64, EvalWeights, FastBoard, FastTopology, MctsConfig,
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

    if mode == "elo" {
        let pairs_per_map = args
            .get(1)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(2);
        let maps = ["malta", "ireland", "antarctica", "four-nations"];
        let t0 = Instant::now();
        let cfg = MctsConfig {
            budget_ms: 25,
            max_iterations: 48,
            rollout_plies: 3,
            exploration: 1.15,
            ..Default::default()
        };
        let mut mcts_wins = 0usize;
        let mut beam_wins = 0usize;
        let mut draws = 0usize;
        let mut rng_state = 0xE10A_BEEF_9999_1111u64;

        for map_name in maps {
            let map_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("res/maps")
                .join(format!("{map_name}.rsm"));
            let Ok(bytes) = std::fs::read(&map_path) else {
                continue;
            };
            let Ok(risk_map::AnyMap::Rsm(rsm)) = risk_map::decode_any_map(&bytes) else {
                continue;
            };
            let adj = risk_map::AdjacencyTable::from_map(&rsm.to_rkm_map());
            let all_tids: Vec<String> = adj.territory_ids().map(str::to_owned).collect();
            let mut mw = 0usize;
            let mut bw = 0usize;
            let mut dw = 0usize;

            for pair_idx in 0..pairs_per_map {
                let mut cap_a = 0usize;
                let mut cap_b = 0usize;
                for _ in 0..32 {
                    rng_state = splitmix64(rng_state);
                    cap_a = (rng_state as usize) % all_tids.len();
                    rng_state = splitmix64(rng_state);
                    cap_b = (rng_state as usize) % all_tids.len();
                    if cap_a != cap_b {
                        break;
                    }
                }
                // Swap seats on identical starting capitals to cancel first-player & spawn bias.
                for swap in 0..2 {
                    let mut game = Game::new(
                        "elo",
                        GameMode::Blitzkrieg,
                        GameConstants {
                            initial_claim_amount: 3,
                            ..Default::default()
                        },
                        palette_preset(None),
                        vec![],
                    )
                    .unwrap();
                    game.map_codename = map_name.to_owned();
                    let pal = game.palette.clone();
                    game.add_player("mcts", "MCTS").unwrap();
                    let n_mcts = game
                        .create_nation(&pal.sorted_color_set[0], "mcts")
                        .unwrap()
                        .identifier
                        .id;
                    game.add_player("beam", "Beam").unwrap();
                    let n_beam = game
                        .create_nation(&pal.sorted_color_set[1], "beam")
                        .unwrap()
                        .identifier
                        .id;
                    let (c_mcts, c_beam) = if swap == 0 {
                        (&all_tids[cap_a], &all_tids[cap_b])
                    } else {
                        (&all_tids[cap_b], &all_tids[cap_a])
                    };
                    game.claims = vec![
                        LegacyClaim {
                            identifier: StringId::new(n_mcts.clone()),
                            territory: LegacyClaimedTerritory {
                                identity: LegacyTerritoryIdentity {
                                    raw_value: c_mcts.clone(),
                                },
                                territory_type: TerritoryType::Capital,
                            },
                        },
                        LegacyClaim {
                            identifier: StringId::new(n_beam.clone()),
                            territory: LegacyClaimedTerritory {
                                identity: LegacyTerritoryIdentity {
                                    raw_value: c_beam.clone(),
                                },
                                territory_type: TerritoryType::Capital,
                            },
                        },
                    ];
                    game.phase = GamePhase::Active;
                    for turn in 0..24 {
                        let mcts_turn = (turn + swap + pair_idx) % 2 == 0;
                        let actor = if mcts_turn { &n_mcts } else { &n_beam };
                        let limit = game.allowed_claim_amount(actor, &adj).min(4) as usize;
                        if limit == 0 {
                            break;
                        }
                        let targets = if mcts_turn {
                            search_best_move_mcts(&game, &adj, actor, limit, cfg).best_targets
                        } else {
                            recommend_move(&game, &adj, actor, limit)
                        };
                        for tid in targets {
                            game.claims
                                .retain(|c| c.territory.identity.raw_value != tid);
                            game.claims.push(LegacyClaim {
                                identifier: StringId::new(actor.clone()),
                                territory: LegacyClaimedTerritory {
                                    identity: LegacyTerritoryIdentity { raw_value: tid },
                                    territory_type: TerritoryType::Plain,
                                },
                            });
                        }
                        let _ = game.resolve_blitzkrieg_pockets(actor, &adj);
                        let cm = game
                            .claims
                            .iter()
                            .filter(|c| c.identifier.id == n_mcts)
                            .count();
                        let cb = game
                            .claims
                            .iter()
                            .filter(|c| c.identifier.id == n_beam)
                            .count();
                        if cm == 0 || cb == 0 {
                            break;
                        }
                    }
                    let cm = game
                        .claims
                        .iter()
                        .filter(|c| c.identifier.id == n_mcts)
                        .count();
                    let cb = game
                        .claims
                        .iter()
                        .filter(|c| c.identifier.id == n_beam)
                        .count();
                    if cm > cb {
                        mw += 1;
                    } else if cb > cm {
                        bw += 1;
                    } else {
                        dw += 1;
                    }
                }
            }
            println!("  {map_name:14}: MCTS {mw} - Beam {bw} - Draw {dw}");
            mcts_wins += mw;
            beam_wins += bw;
            draws += dw;
        }
        let total = (mcts_wins + beam_wins + draws).max(1) as f64;
        let score = (mcts_wins as f64 + 0.5 * draws as f64) / total;
        let elo_diff = if score <= 0.01 {
            -400.0
        } else if score >= 0.99 {
            400.0
        } else {
            -400.0 * (1.0 / score - 1.0).log10()
        };
        println!(
            "Riskgine paired Elo arena ({} games in {:.2}s): MCTS {mcts_wins} - Beam {beam_wins} - Draws {draws} | Win%: {:.1}% | Elo delta: {:+.0}",
            mcts_wins + beam_wins + draws,
            t0.elapsed().as_secs_f64(),
            score * 100.0,
            elo_diff
        );
        return;
    }

    if mode == "benchmark" {
        let games_per_map = args
            .get(1)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(6);
        let maps = ["malta", "ireland", "antarctica", "four-nations", "europe"];
        let t0 = Instant::now();
        let mut total_brier = 0.0f64;
        let mut total_logloss = 0.0f64;
        let mut total_snaps = 0usize;
        let mut rng_state = 0xBADC_0FFE_E123_4567u64;
        for map_name in maps {
            let map_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("res/maps")
                .join(format!("{map_name}.rsm"));
            let Ok(bytes) = std::fs::read(&map_path) else {
                continue;
            };
            let Ok(risk_map::AnyMap::Rsm(rsm)) = risk_map::decode_any_map(&bytes) else {
                continue;
            };
            let adj = risk_map::AdjacencyTable::from_map(&rsm.to_rkm_map());
            let topo = Arc::new(FastTopology::from_adjacency(&adj));
            let all_tids = topo.ids.clone();
            let mut m_brier = 0.0f64;
            let mut m_ll = 0.0f64;
            let mut m_snaps = 0usize;
            for g_idx in 0..games_per_map {
                let gm = if g_idx % 2 == 0 {
                    GameMode::Blitzkrieg
                } else {
                    GameMode::Conquest
                };
                let mut game = Game::new(
                    "bm",
                    gm,
                    GameConstants {
                        initial_claim_amount: 3,
                        ..Default::default()
                    },
                    palette_preset(None),
                    vec![],
                )
                .unwrap();
                game.map_codename = map_name.to_owned();
                let pal = game.palette.clone();
                let players = 4usize;
                let mut nids = Vec::with_capacity(players);
                for (p, color) in pal.sorted_color_set.iter().enumerate().take(players) {
                    let pid = format!("p{p}");
                    game.add_player(pid.clone(), format!("Bot-{p}")).unwrap();
                    nids.push(game.create_nation(color, &pid).unwrap().identifier.id);
                }
                let mut used = std::collections::HashSet::new();
                for nid in &nids {
                    for _ in 0..64 {
                        rng_state = splitmix64(rng_state);
                        let idx = (rng_state as usize) % all_tids.len();
                        if used.insert(idx) {
                            game.claims.push(LegacyClaim {
                                identifier: StringId::new(nid.clone()),
                                territory: LegacyClaimedTerritory {
                                    identity: LegacyTerritoryIdentity {
                                        raw_value: all_tids[idx].clone(),
                                    },
                                    territory_type: TerritoryType::Capital,
                                },
                            });
                            break;
                        }
                    }
                }
                game.phase = GamePhase::Active;
                let mut snaps = Vec::new();
                for turn in 0..(players * 8) {
                    let actor = &nids[(turn + g_idx) % players];
                    let limit = game.allowed_claim_amount(actor, &adj).min(4) as usize;
                    if limit == 0 {
                        continue;
                    }
                    let targets = recommend_move(&game, &adj, actor, limit);
                    for tid in targets {
                        game.claims
                            .retain(|c| c.territory.identity.raw_value != tid);
                        game.claims.push(LegacyClaim {
                            identifier: StringId::new(actor.clone()),
                            territory: LegacyClaimedTerritory {
                                identity: LegacyTerritoryIdentity { raw_value: tid },
                                territory_type: TerritoryType::Plain,
                            },
                        });
                    }
                    if gm == GameMode::Blitzkrieg {
                        let _ = game.resolve_blitzkrieg_pockets(actor, &adj);
                    }
                    if turn >= players && turn % players == 0 {
                        let fb = FastBoard::from_game_with_arc(&game, Arc::clone(&topo));
                        snaps.push(evaluate_board(&fb, &game, &adj).win_probs);
                    }
                }
                let winner_idx = (0..players)
                    .max_by_key(|&p| {
                        game.claims
                            .iter()
                            .filter(|c| c.identifier.id == nids[p])
                            .count()
                    })
                    .unwrap_or(0);
                for probs in snaps {
                    let mut sq = 0.0f64;
                    for (pi, &wp) in probs.iter().enumerate() {
                        let y = if pi == winner_idx { 1.0 } else { 0.0 };
                        let pf = (wp as f64).clamp(1e-6, 1.0 - 1e-6);
                        sq += (pf - y) * (pf - y);
                    }
                    m_brier += sq;
                    m_ll += -(probs[winner_idx] as f64).clamp(1e-6, 1.0).ln();
                    m_snaps += 1;
                }
            }
            if m_snaps > 0 {
                println!(
                    "  {map_name:14} ({m_snaps:3} snaps): Brier={:.4}  LogLoss={:.4}",
                    m_brier / m_snaps as f64,
                    m_ll / m_snaps as f64
                );
                total_brier += m_brier;
                total_logloss += m_ll;
                total_snaps += m_snaps;
            }
        }
        if total_snaps > 0 {
            println!(
                "Riskgine v8 multi-map benchmark ({total_snaps} snaps in {:.2}s): Brier={:.4}  LogLoss={:.4}",
                t0.elapsed().as_secs_f64(),
                total_brier / total_snaps as f64,
                total_logloss / total_snaps as f64
            );
        }
        return;
    }

    if mode == "train" {
        let mut data_root: Option<std::path::PathBuf> = None;
        let mut apply = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--dir" | "--data-dir" => {
                    i += 1;
                    if let Some(v) = args.get(i) {
                        data_root = Some(std::path::PathBuf::from(v));
                    }
                }
                "--apply" => apply = true,
                _ => {}
            }
            i += 1;
        }
        let paths = data_root
            .map(risk_storage::DataPaths::new)
            .unwrap_or_else(risk_storage::DataPaths::from_env);
        let t0 = Instant::now();
        match risk_ai::train::train_from_paths(&paths, apply) {
            Ok(outcome) => {
                println!(
                    "Riskgine {} training ({} games used, {} inputs skipped, {} positions, {} move samples in {:.2}s)",
                    risk_ai::RISKGINE_VERSION,
                    outcome.replays_used,
                    outcome.replays_skipped,
                    outcome.positions,
                    outcome.move_samples,
                    t0.elapsed().as_secs_f64()
                );
                println!(
                    "Loss train {:.4} -> {:.4} | validation {} | improved={} applied={}",
                    outcome.train_loss_before,
                    outcome.train_loss_after,
                    if outcome.independent_validation {
                        format!(
                            "{:.4} -> {:.4}",
                            outcome.validation_loss_before, outcome.validation_loss_after
                        )
                    } else {
                        "unavailable (requires a separate game)".to_owned()
                    },
                    outcome.improved,
                    outcome.applied
                );
                println!(
                    "Optional tiny NNUE-style network: trained={} validation_loss={:?}",
                    outcome.nnue_trained, outcome.nnue_validation_loss
                );
                println!(
                    "Training sources: {} | Held-out sources: {}",
                    outcome.sources, outcome.held_out_sources
                );
                if let Some(path) = outcome.artifact_path {
                    println!("Saved weights-only artifact: {}", path.display());
                }
                println!("Trained weights: {:?}", outcome.weights);
            }
            Err(e) => {
                println!("Riskgine train: {e}");
            }
        }
        return;
    }

    if mode == "calibrate" {
        let paths = risk_storage::DataPaths::from_env();
        let t0 = Instant::now();
        match risk_ai::calibrate_and_save(&paths) {
            Ok(profile) => {
                println!(
                    "Riskgine {} local RAC calibration in {:.2}s: {:.0} evals/s (speed {:.2}x, iteration scale {:.2}x, budget scale {:.2}x, ttEntries {})",
                    risk_ai::RISKGINE_VERSION,
                    t0.elapsed().as_secs_f64(),
                    profile.evals_per_sec,
                    profile.speed_factor,
                    profile.iteration_scale,
                    profile.budget_scale,
                    profile.tt_entries
                );
                println!(
                    "Cached locally at {} (no hardware, replay, or player data uploaded).",
                    paths.riskgine_calibration_file().display()
                );
            }
            Err(e) => println!("Riskgine calibrate: {e}"),
        }
        return;
    }

    if mode == "selfplay" {
        let mut games = 24usize;
        let mut players = 4usize;
        let mut map_name = "malta".to_owned();
        let mut seed = 42u64;
        let mut record = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--games" => {
                    i += 1;
                    if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                        games = v;
                    }
                }
                "--players" => {
                    i += 1;
                    if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                        players = v;
                    }
                }
                "--map" => {
                    i += 1;
                    if let Some(v) = args.get(i) {
                        map_name = v.clone();
                    }
                }
                "--record" => record = true,
                "--seed" => {
                    i += 1;
                    if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                        seed = v;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        players = players.clamp(2, 8);
        let paths = risk_storage::DataPaths::from_env();
        let configured = paths.find_map_file(&map_name);
        let map_path = if record && configured.is_file() {
            configured
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("res/maps")
                .join(format!("{map_name}.rsm"))
        };
        let adj = std::fs::read(&map_path)
            .ok()
            .and_then(|bytes| {
                risk_map::decode_any_map(&bytes)
                    .ok()
                    .map(|map| AdjacencyTable::from_map(&map.to_rkm_map()))
            })
            .unwrap_or_else(|| build_grid(8));
        let topo = Arc::new(FastTopology::from_adjacency(&adj));
        let all_tids = topo.ids.clone();
        let t0 = Instant::now();
        let mut brier_sum = 0.0f64;
        let mut logloss_sum = 0.0f64;
        let mut samples = 0usize;
        let mut bins = [(0.0f64, 0.0f64, 0usize); 5];
        let mut rng_state = seed;
        let mut recorded = 0;

        for g_idx in 0..games {
            let mut game = Game::new(
                "selfplay",
                GameMode::Blitzkrieg,
                GameConstants {
                    initial_claim_amount: 3,
                    ..Default::default()
                },
                palette_preset(None),
                vec![],
            )
            .expect("game");
            game.map_codename = if record {
                adj.codename.clone()
            } else {
                map_name.clone()
            };
            let pal = game.palette.clone();
            let mut nids = Vec::with_capacity(players);
            for (p, color) in pal.sorted_color_set.iter().enumerate().take(players) {
                let pid = format!("p{p}");
                game.add_player(pid.clone(), format!("Bot-{p}")).unwrap();
                let n = game.create_nation(color, &pid).unwrap();
                if record {
                    let stable_id = format!("nation-{p}");
                    game.nations
                        .last_mut()
                        .expect("newly created nation")
                        .identifier = StringId::new(&stable_id);
                    nids.push(stable_id);
                } else {
                    nids.push(n.identifier.id);
                }
            }
            // Random distinct capitals using unbiased SplitMix64.
            let mut used = std::collections::HashSet::new();
            for nid in &nids {
                for _ in 0..64 {
                    rng_state = splitmix64(rng_state);
                    let idx = (rng_state as usize) % all_tids.len();
                    if used.insert(idx) {
                        game.claims.push(LegacyClaim {
                            identifier: StringId::new(nid.clone()),
                            territory: LegacyClaimedTerritory {
                                identity: LegacyTerritoryIdentity {
                                    raw_value: all_tids[idx].clone(),
                                },
                                territory_type: TerritoryType::Capital,
                            },
                        });
                        break;
                    }
                }
            }
            game.phase = GamePhase::Active;
            if record {
                use rand::{rngs::StdRng, SeedableRng};
                use risk_core::{BlitzAttack, ClaimOverride, EndReason};
                let mut rng = StdRng::seed_from_u64(splitmix64(seed ^ g_idx as u64));
                let mut positions = Vec::new();
                if used.len() != players {
                    continue;
                }
                for _ in 0..(players * 40) {
                    let Some(nation) = game.current_nation().map(|n| n.identifier.id.clone())
                    else {
                        break;
                    };
                    positions.push(game.to_legacy_save());
                    let limit = game.allowed_claim_amount(&nation, &adj).min(4) as usize;
                    let targets = recommend_move(&game, &adj, &nation, limit);
                    if !targets.is_empty() {
                        let _ = game.claim(
                            &nation,
                            &targets,
                            ClaimOverride::Exact,
                            &adj,
                            &BlitzAttack,
                            &mut rng,
                        );
                    }
                    game.resolve_blitzkrieg_pockets(&nation, &adj);
                    let Ok(update) = game.update(true, &adj) else {
                        break;
                    };
                    if update.end_reason == EndReason::Defeat {
                        let Some(winner) = game.nations.first() else {
                            break;
                        };
                        let data = risk_ai::train::SelfPlayGame {
                            schema_version: risk_storage::expert::SCHEMA_VERSION,
                            engine_version: risk_ai::RISKGINE_VERSION.to_owned(),
                            seed,
                            game_number: g_idx,
                            players,
                            topology: risk_storage::expert::Topology::capture(&adj),
                            positions,
                            final_state: game.to_legacy_save(),
                            winner_nation: winner.identifier.id.clone(),
                        };
                        match data.save(&paths) {
                            Ok(()) => recorded += 1,
                            Err(error) => {
                                eprintln!("Could not save self-play game {g_idx}: {error}");
                                std::process::exit(1);
                            }
                        }
                        break;
                    }
                    if game.phase == GamePhase::Ended {
                        break;
                    }
                }
                continue;
            }
            let mut snapshots: Vec<Vec<f32>> = Vec::new();
            for turn in 0..(players * 10) {
                let actor_idx = (turn + g_idx) % players;
                let actor = &nids[actor_idx];
                let limit = game.allowed_claim_amount(actor, &adj).min(4) as usize;
                if limit == 0 {
                    continue;
                }
                let targets = recommend_move(&game, &adj, actor, limit);
                for tid in targets {
                    game.claims
                        .retain(|c| c.territory.identity.raw_value != tid);
                    game.claims.push(LegacyClaim {
                        identifier: StringId::new(actor.clone()),
                        territory: LegacyClaimedTerritory {
                            identity: LegacyTerritoryIdentity { raw_value: tid },
                            territory_type: TerritoryType::Plain,
                        },
                    });
                }
                let _ = game.resolve_blitzkrieg_pockets(actor, &adj);
                if turn >= players && turn % players == 0 {
                    let fb = FastBoard::from_game_with_arc(&game, Arc::clone(&topo));
                    let ev = evaluate_board(&fb, &game, &adj);
                    snapshots.push(ev.win_probs);
                }
                let alive = nids
                    .iter()
                    .filter(|nid| game.claims.iter().any(|c| c.identifier.id == **nid))
                    .count();
                if alive <= 1 {
                    break;
                }
            }
            let winner_idx = (0..players)
                .max_by_key(|&p| {
                    game.claims
                        .iter()
                        .filter(|c| c.identifier.id == nids[p])
                        .count()
                })
                .unwrap_or(0);
            for probs in snapshots {
                let mut sq = 0.0f64;
                for (p_idx, &wp) in probs.iter().enumerate() {
                    let y = if p_idx == winner_idx { 1.0 } else { 0.0 };
                    let p_f = (wp as f64).clamp(1e-6, 1.0 - 1e-6);
                    sq += (p_f - y) * (p_f - y);
                    let bin = ((p_f * 5.0).floor() as usize).min(4);
                    bins[bin].0 += p_f;
                    bins[bin].1 += y;
                    bins[bin].2 += 1;
                }
                let p_win = (probs[winner_idx] as f64).clamp(1e-6, 1.0);
                brier_sum += sq;
                logloss_sum += -p_win.ln();
                samples += 1;
            }
        }
        if record {
            println!("Saved {recorded} of {games} self-play games with decisive outcomes under res/training/selfplay.");
            return;
        }
        let n_samp = samples.max(1) as f64;
        println!(
            "Riskgine {} selfplay ({games} games, {players}p, map={map_name}, {samples} snapshots in {:.2}s)",
            risk_ai::RISKGINE_VERSION,
            t0.elapsed().as_secs_f64()
        );
        println!(
            "Multiclass Brier: {:.4} | Log loss: {:.4}",
            brier_sum / n_samp,
            logloss_sum / n_samp
        );
        for (idx, &(psum, ysum, cnt)) in bins.iter().enumerate() {
            if cnt > 0 {
                println!(
                    "  Bin {}..{}%: pred={:.1}% actual={:.1}% (n={cnt})",
                    idx * 20,
                    (idx + 1) * 20,
                    (psum / cnt as f64) * 100.0,
                    (ysum / cnt as f64) * 100.0
                );
            }
        }
        return;
    }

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
            tt_entries: 2048,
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
        "Riskgine {} bench: {iterations} full analyses on 100-tile grid in {elapsed_ms:.2} ms ({:.2} ms/move)",
        risk_ai::RISKGINE_VERSION,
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
