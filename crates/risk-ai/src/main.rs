use std::time::Instant;

use risk_ai::{analyze_transition, recommend_move, FastBoard, FastTopology};
use risk_core::{
    palette_preset, Game, GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
    LegacyTerritoryIdentity, StringId, TerritoryType,
};
use risk_map::{AdjacencyTable, Border, RkmMap, Territory};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("bench");
    if mode != "bench" && mode != "arena" {
        eprintln!("Usage: risk-ai [bench|arena]");
        std::process::exit(1);
    }

    // Build a 10x10 grid graph (100 territories) for fast deterministic benchmarking.
    let size = 10usize;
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
    let adj = AdjacencyTable::from_map(&RkmMap {
        codename: "grid10".to_owned(),
        display_name: "Grid 10x10".to_owned(),
        author: "risk-ai".to_owned(),
        vertices,
        edges,
        base_layer_png: vec![],
        text_layer_png: None,
        checksum: [0; 64],
    });

    let mut game = Game::new(
        "bench",
        GameMode::Conquest,
        GameConstants {
            initial_claim_amount: 4,
            ..Default::default()
        },
        palette_preset(None),
        vec![],
    )
    .expect("game");
    game.map_codename = "grid10".to_owned();
    let pal = game.palette.clone();
    game.add_player("p1", "Riskgine").unwrap();
    game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
    game.add_player("p2", "Opponent").unwrap();
    game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
    let n1 = game.nations[0].identifier.id.clone();
    let n2 = game.nations[1].identifier.id.clone();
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
            identifier: StringId::new(n2),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "9_9".to_owned(),
                },
                territory_type: TerritoryType::Capital,
            },
        },
    ];
    game.phase = GamePhase::Active;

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
        "Riskgine v2.1 {mode}: {iterations} full analyses on 100-tile grid in {elapsed_ms:.2} ms ({:.2} ms/move)",
        elapsed_ms / iterations as f64
    );
    println!("Top beam line: {}", recs.join(", "));
}
