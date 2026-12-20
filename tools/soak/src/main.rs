use std::path::PathBuf;
use std::time::Instant;

use rand::rngs::StdRng;
use rand::SeedableRng;
use risk_core::{
    ClaimOverride, Game, GameConstants, GameMode, LegacyColor, LegacyPalette, LegacySave,
    StandardAttack, TurnOrder,
};
use risk_map::{decode_rkm, AdjacencyTable, RkmMetadata};
use risk_render::{
    encode_png, golden_pixel_hash, render_game_png, CapitalMask, MapRenderTemplate,
    TypographyEngine, MAP_TARGET_WIDTH,
};
use risk_storage::read_json;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let repo_root = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".."));
    let out_dir = args
        .get(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("spike-out"));
    std::fs::create_dir_all(&out_dir).expect("create spike-out");

    println!("=== heydan.rs Phase 2 Spike & Benchmark ===");
    println!("repo_root = {}", repo_root.display());

    // 1. RKM decode benchmark (europe.rkm)
    let rkm_bytes = std::fs::read(repo_root.join("res/maps/europe.rkm")).expect("europe.rkm");
    let t0 = Instant::now();
    let rkm = decode_rkm(&rkm_bytes).expect("decode europe.rkm");
    let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t0 = Instant::now();
    let adj = AdjacencyTable::from_map(&rkm);
    let adj_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "RKM decode (europe.rkm, {} bytes, V={}, E={}): {:.2} ms | adjacency: {:.2} ms",
        rkm_bytes.len(),
        rkm.vertices.len(),
        rkm.edges.len(),
        decode_ms,
        adj_ms
    );

    // 2. Template build benchmark
    let t0 = Instant::now();
    let template = MapRenderTemplate::build(&rkm).expect("build template");
    let template_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Template build ({}x{}, {:.2} MiB): {:.2} ms",
        template.width,
        template.height,
        template.estimated_bytes as f64 / (1024.0 * 1024.0),
        template_ms
    );

    let meta: RkmMetadata =
        read_json(&repo_root.join("res/maps/metadata/europe.json")).expect("europe.json");
    let mask_bytes =
        std::fs::read(repo_root.join("res/images/capital-mask.png")).expect("capital-mask.png");
    let mask = CapitalMask::from_png_bytes(&mask_bytes).expect("mask");
    let save: LegacySave = read_json(&repo_root.join("src/test/resources/fixtures/conquest.json"))
        .expect("conquest.json");
    let game = Game::from_legacy_save(save).expect("game");

    // 3. Typography engine init & spike sheet
    let t0 = Instant::now();
    let mut typo = TypographyEngine::new(&repo_root.join("res/font"));
    let font_init_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "TypographyEngine init ({} bundled fonts): {:.2} ms",
        typo.loaded_font_files(),
        font_init_ms
    );

    let t0 = Instant::now();
    let (sw, sh, s_rgba) = typo.render_typography_spike();
    let spike_cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let spike_png = encode_png(sw, sh, &s_rgba).expect("encode spike");
    let spike_path = out_dir.join("typography-spike.png");
    std::fs::write(&spike_path, &spike_png).expect("write spike");

    let t0 = Instant::now();
    let _ = typo.render_typography_spike();
    let spike_warm_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Typography spike -> {} ({} bytes) | cold: {:.2} ms | warm(label cache): {:.2} ms | hits={} misses={} cache_bytes={}",
        spike_path.display(),
        spike_png.len(),
        spike_cold_ms,
        spike_warm_ms,
        typo.label_cache.hits,
        typo.label_cache.misses,
        typo.label_cache.current_bytes()
    );

    // 4. Full map render benchmark (cold vs warm label cache)
    let mut typo_fresh = TypographyEngine::new(&repo_root.join("res/font"));
    let t0 = Instant::now();
    let png_cold = render_game_png(
        &game,
        &rkm.display_name,
        &template,
        &meta,
        Some(&mask),
        &mut typo_fresh,
    )
    .expect("render cold");
    let render_cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut samples = Vec::with_capacity(10);
    let mut last_png = png_cold.clone();
    for _ in 0..10 {
        let t0 = Instant::now();
        last_png = render_game_png(
            &game,
            &rkm.display_name,
            &template,
            &meta,
            Some(&mask),
            &mut typo_fresh,
        )
        .expect("render warm");
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let map_out = out_dir.join("europe-conquest.png");
    std::fs::write(&map_out, &last_png).expect("write europe-conquest.png");
    let decoded = image::load_from_memory(&last_png)
        .expect("decode")
        .into_rgba8();
    let hash = golden_pixel_hash(decoded.width(), decoded.height(), decoded.as_raw());
    println!(
        "Render europe conquest -> {} ({}x{}, {} bytes, target={})",
        map_out.display(),
        decoded.width(),
        decoded.height(),
        last_png.len(),
        MAP_TARGET_WIDTH
    );
    println!(
        "  cold: {:.2} ms | warm p50: {:.2} ms | warm p95: {:.2} ms | sha256={hash}",
        render_cold_ms, samples[4], samples[9]
    );

    // 5. Claim + update microbenchmark (1000 iterations)
    let c = |order: i32, name: &str, r: u8, g: u8, b: u8| LegacyColor {
        order,
        name: name.to_owned(),
        r,
        g,
        b,
    };
    let palette = LegacyPalette {
        name: "Bench".to_owned(),
        text_color: c(i32::MIN, "Text", 0, 0, 0),
        border_color: c(i32::MIN, "Border", 0, 0, 0),
        territory_color: c(i32::MIN, "T", 0, 0, 0),
        land_color: c(i32::MIN, "L", 0, 0, 0),
        water_color: c(i32::MIN, "W", 0, 0, 0),
        connection_color: c(i32::MIN, "C", 0, 0, 0),
        sorted_color_set: vec![
            c(0, "Salmon", 255, 140, 150),
            c(1, "Lavender", 155, 120, 190),
        ],
    };
    let mut g = Game::new(
        "bench",
        GameMode::Conquest,
        GameConstants {
            maximum_players: 2,
            ..Default::default()
        },
        palette.clone(),
        vec![],
    )
    .unwrap();
    g.select_map("europe").unwrap();
    g.add_player("1", "P1").unwrap();
    g.add_player("2", "P2").unwrap();
    let n1 = g.create_nation(&palette.sorted_color_set[0], "1").unwrap();
    let n2 = g.create_nation(&palette.sorted_color_set[1], "2").unwrap();
    let mut rng = StdRng::seed_from_u64(1234);
    g.claim(
        &n1.identifier.id,
        &["10A".into()],
        ClaimOverride::None,
        &adj,
        &StandardAttack,
        &mut rng,
    )
    .unwrap();
    g.claim(
        &n2.identifier.id,
        &["10B".into()],
        ClaimOverride::None,
        &adj,
        &StandardAttack,
        &mut rng,
    )
    .unwrap();
    g.start(TurnOrder::Standard, false, false, &mut rng)
        .unwrap();

    let t0 = Instant::now();
    let mut ticks = 0u32;
    for _ in 0..1000 {
        let _ = g.update(true, &adj);
        ticks += 1;
    }
    let update_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / ticks as f64;
    println!("Game.update(true) avg over {ticks} ticks: {update_us:.2} us");

    // 6. Sample alliance graph PNG
    let mut ag = Game::new(
        "graph",
        GameMode::Conquest,
        GameConstants {
            maximum_players: 6,
            ..Default::default()
        },
        risk_core::gothic6(),
        vec![risk_core::LegacyFeatureFlag {
            feature: risk_core::Feature::Alliances,
            enabled: true,
        }],
    )
    .unwrap();
    ag.select_map("europe").unwrap();
    for i in 0..4 {
        let id = format!("{}", i + 1);
        ag.add_player(&id, format!("P{}", i + 1)).unwrap();
        let col = ag.palette.sorted_color_set[i].clone();
        ag.create_nation(&col, &id).unwrap();
    }
    ag.phase = risk_core::GamePhase::Active;
    let ids: Vec<String> = ag.nations.iter().map(|n| n.identifier.id.clone()).collect();
    let _ = ag.ally(&ids[0], &ids[1]);
    let _ = ag.ally(&ids[1], &ids[0]);
    let _ = ag.ally(&ids[1], &ids[2]);
    let _ = ag.ally(&ids[2], &ids[3]);
    let graph_png = risk_render::render_alliance_graph_png(&ag).expect("graph png");
    let graph_path = out_dir.join("ally-graph.png");
    std::fs::write(&graph_path, &graph_png).expect("write ally-graph.png");
    println!(
        "Alliance graph -> {} ({} bytes)",
        graph_path.display(),
        graph_png.len()
    );

    // 7. Font comparison sheet for matching Java's color list font exactly
    let candidates = [
        ("Raleway SemiBold (N)", "Raleway SemiBold", false),
        ("Raleway (N)", "Raleway", false),
        ("Open Sans (N)", "Open Sans", false),
        ("Noto Sans (N)", "Noto Sans", false),
        ("Arial (N)", "Arial", false),
        ("Segoe UI (N)", "Segoe UI", false),
    ];
    let cw = 320u32;
    let rh = 38u32;
    let ch = rh * candidates.len() as u32 + 12;
    let mut cbuf = vec![255u8; (cw as usize) * (ch as usize) * 4];
    for px in cbuf.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[255, 140, 150, 255]);
    }
    let mut typo_cmp = TypographyEngine::new(&repo_root.join("res/font"));
    for (i, (label, fam, bold)) in candidates.iter().enumerate() {
        let y = 6 + (i as i32) * (rh as i32);
        typo_cmp.paint_text_in_bounds(
            &mut cbuf,
            cw,
            ch,
            &format!("SALMON  LAVENDER  ({label})"),
            fam,
            *bold,
            [116, 79, 40, 255],
            8,
            y,
            cw as i32 - 8,
            y + 28,
            false,
            false,
            12.0,
            15.0,
        );
    }
    let cmp_png = encode_png(cw, ch, &cbuf).expect("encode cmp");
    std::fs::write(out_dir.join("font-compare.png"), &cmp_png).expect("write font-compare.png");
    println!("Font compare -> {}/font-compare.png", out_dir.display());
}
