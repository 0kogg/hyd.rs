pub mod campaign_icons;
pub mod encode;
pub mod eval_graph;
pub mod graph;
pub mod template;
pub mod typography;
pub mod view;

use std::collections::HashMap;

use image::RgbaImage;
use risk_core::{Feature, Game, TerritoryType};
use risk_map::{Biome, RkmMetadata};

pub use campaign_icons::{draw_campaign_icons, draw_campaign_rails, draw_campaign_rails_masked};

pub use encode::{downscale, encode_png, golden_pixel_hash, MAP_TARGET_WIDTH};
pub use eval_graph::{render_eval_graph_png, EvalMarker};
pub use graph::render_alliance_graph_png;
pub use template::{
    adjust_capital_brightness_rgba, blend_src_over, CapitalMask, MapRenderTemplate, RenderError,
};
pub use typography::{
    blit_rgba, LabelCache, LabelCacheKey, RasterizedLabel, TypographyEngine,
    TYPOGRAPHY_SPIKE_FIXTURES,
};
pub use view::{draw_dynamic_game_ui, render_palette_display};

/// Renders a complete game map snapshot to a downscaled lossless PNG byte vector.
pub fn render_game_png(
    game: &Game,
    map_display_name: &str,
    template: &MapRenderTemplate,
    metadata: &RkmMetadata,
    capital_mask: Option<&CapitalMask>,
    typo: &mut TypographyEngine,
) -> Result<Vec<u8>, RenderError> {
    render_game_png_with_supply(
        game,
        map_display_name,
        template,
        metadata,
        capital_mask,
        typo,
        None,
    )
}

/// Returns a subtle cartographic tint color for unclaimed land in `Campaign` games,
/// keeping strong contrast against dark brown (`#744F28`) territory labels.
/// `Biome::Plains` returns `None` so it uses the map's natural parchment base.
pub fn biome_tint_rgba(biome: Biome) -> Option<[u8; 4]> {
    match biome {
        Biome::Plains => None,
        Biome::Forest => Some([180, 210, 172, 255]),
        Biome::Hills => Some([216, 202, 164, 255]),
        Biome::Mountain => Some([176, 182, 196, 255]),
        Biome::Desert => Some([242, 214, 158, 255]),
        Biome::Urban => Some([224, 192, 198, 255]),
    }
}

/// Renders a game map snapshot, drawing a subtle diagonal hatch on unsupplied `Campaign` tiles.
pub fn render_game_png_with_supply(
    game: &Game,
    map_display_name: &str,
    template: &MapRenderTemplate,
    metadata: &RkmMetadata,
    capital_mask: Option<&CapitalMask>,
    typo: &mut TypographyEngine,
    unsupplied: Option<&std::collections::BTreeSet<String>>,
) -> Result<Vec<u8>, RenderError> {
    render_game_png_with_campaign(
        game,
        map_display_name,
        template,
        metadata,
        capital_mask,
        typo,
        unsupplied,
        None,
    )
}

/// Renders a game map snapshot with optional `Campaign` unsupplied hatch and unclaimed biome tints.
#[allow(clippy::too_many_arguments)]
pub fn render_game_png_with_campaign(
    game: &Game,
    map_display_name: &str,
    template: &MapRenderTemplate,
    metadata: &RkmMetadata,
    capital_mask: Option<&CapitalMask>,
    typo: &mut TypographyEngine,
    unsupplied: Option<&std::collections::BTreeSet<String>>,
    biomes: Option<&HashMap<String, Biome>>,
) -> Result<Vec<u8>, RenderError> {
    let mut rgba = template.new_base_buffer();

    let is_campaign = game.is_feature_enabled(Feature::Campaign);

    if is_campaign {
        if let Some(map_biomes) = biomes {
            for (tid, &biome) in map_biomes {
                if !template.has_territory(tid) {
                    continue;
                }
                if let Some(tint) = biome_tint_rgba(biome) {
                    template.fill_territory(&mut rgba, tid, tint);
                }
            }
        }

        let mut nation_idx_map: HashMap<&str, usize> = HashMap::with_capacity(game.nations.len());
        let mut nation_palette: Vec<([u8; 4], [u8; 4])> = Vec::with_capacity(game.nations.len());
        for nation in &game.nations {
            let Some(color) = game.palette.color_by_id(nation.color_id) else {
                continue;
            };
            let fill = color.rgba();
            let mask_fill = adjust_capital_brightness_rgba(fill);
            let idx = nation_palette.len();
            nation_palette.push((fill, mask_fill));
            nation_idx_map.insert(nation.identifier.id.as_str(), idx);
        }

        let mut claim_entries: Vec<(&str, usize, bool, bool)> =
            Vec::with_capacity(game.claims.len());
        for claim in &game.claims {
            let tid = claim.territory.identity.raw_value.as_str();
            let Some(&n_idx) = nation_idx_map.get(claim.identifier.id.as_str()) else {
                continue;
            };
            if !template.has_territory(tid) {
                continue;
            }
            let is_capital = claim.territory.territory_type == TerritoryType::Capital;
            let is_unsupplied = unsupplied.is_some_and(|set| set.contains(tid));
            claim_entries.push((tid, n_idx, is_capital, is_unsupplied));
        }

        template.fill_campaign_territories(
            &mut rgba,
            &claim_entries,
            &nation_palette,
            capital_mask,
        );
    } else {
        let mut nation_idx_map: HashMap<&str, usize> = HashMap::with_capacity(game.nations.len());
        let mut nation_palette: Vec<([u8; 4], [u8; 4])> = Vec::with_capacity(game.nations.len());
        for nation in &game.nations {
            let Some(color) = game.palette.color_by_id(nation.color_id) else {
                continue;
            };
            let fill = color.rgba();
            let mask_fill = adjust_capital_brightness_rgba(fill);
            let idx = nation_palette.len();
            nation_palette.push((fill, mask_fill));
            nation_idx_map.insert(nation.identifier.id.as_str(), idx);
        }

        let mut claim_entries: Vec<(&str, usize, bool, bool)> =
            Vec::with_capacity(game.claims.len());
        for claim in &game.claims {
            let tid = claim.territory.identity.raw_value.as_str();
            let Some(&n_idx) = nation_idx_map.get(claim.identifier.id.as_str()) else {
                continue;
            };
            if !template.has_territory(tid) {
                continue;
            }
            let is_capital = claim.territory.territory_type == TerritoryType::Capital;
            claim_entries.push((tid, n_idx, is_capital, false));
        }

        template.fill_classic_territories(&mut rgba, &claim_entries, &nation_palette, capital_mask);
    }

    if game.is_feature_enabled(Feature::Campaign) && !game.campaign.is_empty() {
        let centroids = template.territory_centroids();
        let text_mask = template.cached_text_mask();
        draw_campaign_rails_masked(
            &mut rgba,
            template.width,
            template.height,
            &game.campaign,
            centroids,
            Some(text_mask),
        );
        template.draw_text_layer(&mut rgba);
        draw_campaign_icons(
            &mut rgba,
            template.width,
            template.height,
            &game.campaign,
            template,
        );
    } else {
        template.draw_text_layer(&mut rgba);
    }

    let players: Vec<_> = game.players.iter().cloned().collect();
    draw_dynamic_game_ui(
        &mut rgba,
        template.width,
        template.height,
        metadata,
        &game.palette,
        map_display_name,
        &players,
        &game.nations,
        typo,
    );

    let full = RgbaImage::from_raw(template.width, template.height, rgba).ok_or(
        RenderError::DimensionsTooLarge(template.width, template.height),
    )?;
    let scaled = downscale(full, MAP_TARGET_WIDTH);
    encode_png(scaled.width(), scaled.height(), scaled.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{Game, LegacySave};
    use risk_map::decode_rkm;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = dir
            .ancestors()
            .nth(2)
            .expect("crates/risk-render must sit under workspace root.");
        root.to_path_buf()
    }

    #[test]
    fn renders_europe_conquest_fixture_and_typography_spike() {
        let root = repo_root();
        let rkm_bytes = std::fs::read(root.join("res/maps/europe.rkm")).expect("europe.rkm");
        let rkm = decode_rkm(&rkm_bytes).expect("decode europe.rkm");
        let template = MapRenderTemplate::build(&rkm).expect("build template");
        assert_eq!(template.width, 2360);
        assert_eq!(template.height, 1480);

        let meta_bytes =
            std::fs::read(root.join("res/maps/metadata/europe.json")).expect("europe.json");
        let meta: RkmMetadata = serde_json::from_slice(&meta_bytes).expect("parse metadata");
        let mask_bytes =
            std::fs::read(root.join("res/images/capital-mask.png")).expect("capital-mask.png");
        let mask = CapitalMask::from_png_bytes(&mask_bytes).expect("load mask");

        let save_raw =
            std::fs::read_to_string(root.join("src/test/resources/fixtures/conquest.json"))
                .expect("conquest.json");
        let save: LegacySave = serde_json::from_str(&save_raw).expect("parse save");
        let game = Game::from_legacy_save(save).expect("game");

        let mut typo = TypographyEngine::new(&root.join("res/font"));
        assert!(typo.loaded_font_files() >= 10);

        let png = render_game_png(
            &game,
            &rkm.display_name,
            &template,
            &meta,
            Some(&mask),
            &mut typo,
        )
        .expect("render game");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        let decoded = image::load_from_memory(&png)
            .expect("decode rendered png")
            .into_rgba8();
        assert_eq!(decoded.width(), MAP_TARGET_WIDTH);
        let preview_dir = root.join("heydan-rs/spike-out");
        let _ = std::fs::create_dir_all(&preview_dir);
        let _ = std::fs::write(preview_dir.join("classic-borders-europe.png"), &png);

        // Verify typography spike renders cleanly with label caching.
        let (sw, sh, s_rgba) = typo.render_typography_spike();
        let spike_png = encode_png(sw, sh, &s_rgba).expect("encode spike");
        assert!(spike_png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(!typo.label_cache.is_empty());
    }

    #[test]
    fn renders_alliance_graph_empty_and_populated() {
        let empty = Game::new(
            "g0",
            risk_core::GameMode::Conquest,
            risk_core::GameConstants {
                maximum_players: 6,
                ..Default::default()
            },
            risk_core::gothic6(),
            vec![],
        )
        .unwrap();
        let empty_png = render_alliance_graph_png(&empty).expect("empty graph");
        let img = image::load_from_memory(&empty_png).unwrap();
        assert_eq!(img.width(), 256);
        assert_eq!(img.height(), 144);

        let root = repo_root();
        let save_raw =
            std::fs::read_to_string(root.join("src/test/resources/fixtures/conquest.json"))
                .unwrap();
        let save: LegacySave = serde_json::from_str(&save_raw).unwrap();
        let mut game = Game::from_legacy_save(save).unwrap();
        game.feature_flags.push(risk_core::LegacyFeatureFlag {
            feature: risk_core::Feature::Alliances,
            enabled: true,
        });
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        let _ = game.ally(&n1, &n2);
        let pop_png = render_alliance_graph_png(&game).expect("populated graph");
        let pop_img = image::load_from_memory(&pop_png).unwrap();
        assert_eq!(pop_img.width(), 400);
        assert_eq!(pop_img.height(), 400);
    }

    #[test]
    fn renders_campaign_icons_rails_and_unsupplied_hatch() {
        let root = repo_root();
        let rkm_bytes = std::fs::read(root.join("res/maps/europe.rkm")).unwrap();
        let rkm = decode_rkm(&rkm_bytes).unwrap();
        let template = MapRenderTemplate::build(&rkm).unwrap();
        let meta: RkmMetadata = serde_json::from_slice(
            &std::fs::read(root.join("res/maps/metadata/europe.json")).unwrap(),
        )
        .unwrap();
        let save: LegacySave = serde_json::from_slice(
            &std::fs::read(root.join("src/test/resources/fixtures/conquest.json")).unwrap(),
        )
        .unwrap();
        let mut game = Game::from_legacy_save(save).unwrap();
        game.feature_flags.push(risk_core::LegacyFeatureFlag {
            feature: Feature::Campaign,
            enabled: true,
        });
        game.campaign.settlements.insert(
            "10L".to_owned(),
            risk_core::SettlementState {
                tier: risk_core::SettlementTier::Metropolis,
                turns_held: 0,
            },
        );
        game.campaign.settlements.insert(
            "12F".to_owned(),
            risk_core::SettlementState {
                tier: risk_core::SettlementTier::City,
                turns_held: 0,
            },
        );
        game.campaign.settlements.insert(
            "1F".to_owned(),
            risk_core::SettlementState {
                tier: risk_core::SettlementTier::Town,
                turns_held: 0,
            },
        );
        game.campaign.settlements.insert(
            "10D".to_owned(),
            risk_core::SettlementState {
                tier: risk_core::SettlementTier::Town,
                turns_held: 0,
            },
        );
        game.claims.push(risk_core::LegacyClaim {
            identifier: risk_core::StringId::new(game.nations[1].identifier.id.clone()),
            territory: risk_core::LegacyClaimedTerritory {
                identity: risk_core::LegacyTerritoryIdentity {
                    raw_value: "1F".to_owned(),
                },
                territory_type: TerritoryType::Plain,
            },
        });
        game.claims.push(risk_core::LegacyClaim {
            identifier: risk_core::StringId::new(game.nations[1].identifier.id.clone()),
            territory: risk_core::LegacyClaimedTerritory {
                identity: risk_core::LegacyTerritoryIdentity {
                    raw_value: "10D".to_owned(),
                },
                territory_type: TerritoryType::Plain,
            },
        });
        game.campaign.buildings.insert(
            "10L".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::Factory,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.buildings.insert(
            "11L".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::Airport,
                level: 1,
                damaged: true,
            },
        );
        game.campaign.buildings.insert(
            "12F".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::Fort,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.buildings.insert(
            "11F".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::AntiAir,
                level: 1,
                damaged: false,
            },
        );
        game.campaign
            .rails
            .insert(risk_core::CampaignState::normalize_rail("10L", "11L"));
        let mut unsupplied = std::collections::BTreeSet::new();
        unsupplied.insert("11F".to_owned());

        let mut typo = TypographyEngine::new(&root.join("res/font"));
        let europe_rsm = risk_map::decode_rsm(
            &std::fs::read(root.join("heydan-rs/res/maps/europe.rsm")).unwrap(),
        )
        .expect("decode europe.rsm");
        let biomes: HashMap<String, Biome> = europe_rsm
            .manifest
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.biome))
            .collect();
        let png = render_game_png_with_campaign(
            &game,
            &rkm.display_name,
            &template,
            &meta,
            None,
            &mut typo,
            Some(&unsupplied),
            Some(&biomes),
        )
        .expect("render campaign");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 20_000);
        let out_dir = root.join("heydan-rs/spike-out");
        let _ = std::fs::create_dir_all(&out_dir);
        let _ = std::fs::write(out_dir.join("campaign-europe.png"), &png);

        // Render a richer 4-nation Europe Campaign preview to visually verify Unciv/WorldBox borders + tints.
        let mut multi = Game::new(
            "campaign-borders",
            risk_core::GameMode::Conquest,
            risk_core::GameConstants::default(),
            risk_core::palette_preset(None),
            vec![risk_core::LegacyFeatureFlag {
                feature: Feature::Campaign,
                enabled: true,
            }],
        )
        .unwrap();
        let pal = multi.palette.clone();
        let colors = ["COBALT", "SALMON", "GOLD", "FOREST"];
        let clusters: [(&[&str], &str); 4] = [
            // France/Spain border (Cobalt)
            (
                &["12D", "11D", "10D", "1G", "1E", "5B", "7E", "11B", "12B"],
                "11D",
            ),
            // Alps/Germany/Italy (Salmon)
            (
                &[
                    "1F", "2F", "3F", "12F", "11F", "9D", "7D", "8D", "6D", "5F", "10F",
                ],
                "12F",
            ),
            // Balkans/Austria/Hungary (Gold - tests bright color border contrast!)
            (
                &["4F", "5I", "1N", "2N", "3N", "12N", "11N", "7N", "8N", "4N"],
                "1N",
            ),
            // Poland/Scandinavia/Baltic (Forest - tests green over forest/plains!)
            (
                &[
                    "10G", "11G", "9G", "8G", "10H", "1H", "9H", "1U", "5S", "6S",
                ],
                "9G",
            ),
        ];
        for (i, (tiles, cap)) in clusters.iter().enumerate() {
            let pid = format!("p{i}");
            let _ = multi.add_player(&pid, colors[i]);
            let col = pal
                .sorted_color_set
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(colors[i]))
                .unwrap();
            let _ = multi.create_nation(col, &pid);
            let nid = multi.nations[i].identifier.id.clone();
            for &t in *tiles {
                multi.claims.push(risk_core::LegacyClaim {
                    identifier: risk_core::StringId::new(nid.clone()),
                    territory: risk_core::LegacyClaimedTerritory {
                        identity: risk_core::LegacyTerritoryIdentity {
                            raw_value: t.to_owned(),
                        },
                        territory_type: if t == *cap {
                            TerritoryType::Capital
                        } else {
                            TerritoryType::Plain
                        },
                    },
                });
            }
        }
        multi.campaign.settlements.insert(
            "12F".to_owned(),
            risk_core::SettlementState {
                tier: risk_core::SettlementTier::City,
                turns_held: 0,
            },
        );
        multi.campaign.buildings.insert(
            "1F".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::Fort,
                level: 1,
                damaged: false,
            },
        );
        multi.campaign.buildings.insert(
            "7E".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::CommandPost,
                level: 1,
                damaged: false,
            },
        );
        multi.campaign.buildings.insert(
            "10G".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::RepairDepot,
                level: 1,
                damaged: false,
            },
        );
        multi.campaign.buildings.insert(
            "1E".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::ResearchCenter,
                level: 2,
                damaged: false,
            },
        );
        multi.campaign.buildings.insert(
            "1N".to_owned(),
            risk_core::BuildingState {
                kind: risk_core::BuildingKind::ResearchCenter,
                level: 3,
                damaged: false,
            },
        );
        multi
            .campaign
            .rails
            .insert(risk_core::CampaignState::normalize_rail("11D", "10D"));
        let mut unsup2 = std::collections::BTreeSet::new();
        unsup2.insert("11F".to_owned());
        let mask_bytes = std::fs::read(root.join("res/images/capital-mask.png")).unwrap();
        let mask = CapitalMask::from_png_bytes(&mask_bytes).unwrap();
        let multi_png = render_game_png_with_campaign(
            &multi,
            &rkm.display_name,
            &template,
            &meta,
            Some(&mask),
            &mut typo,
            Some(&unsup2),
            Some(&biomes),
        )
        .expect("render multi campaign");
        let _ = std::fs::write(out_dir.join("campaign-borders-europe.png"), &multi_png);
    }

    #[test]
    fn decodes_all_bundled_rsm_maps_with_real_biomes_and_renders_previews() {
        let root = repo_root();
        let maps_dir = root.join("heydan-rs/res/maps");
        let out_dir = root.join("heydan-rs/spike-out");
        let _ = std::fs::create_dir_all(&out_dir);
        let mut typo = TypographyEngine::new(&root.join("heydan-rs/res/font"));
        let mut count = 0usize;

        for entry in std::fs::read_dir(&maps_dir)
            .expect("read maps dir")
            .flatten()
        {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("rsm") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap()
                .to_owned();
            let bytes = std::fs::read(&path).expect("read rsm");
            let rsm = risk_map::decode_rsm(&bytes).unwrap_or_else(|e| panic!("{stem}: {e}"));
            let non_plains = rsm
                .manifest
                .nodes
                .iter()
                .filter(|n| n.biome != Biome::Plains)
                .count();
            assert!(non_plains > 0, "{stem} should have real non-plains biomes");
            count += 1;

            if matches!(
                stem.as_str(),
                "north-america" | "mediterranean" | "four-nations" | "taiwan"
            ) {
                let rkm = rsm.to_rkm_map();
                let template = MapRenderTemplate::build(&rkm).expect("template");
                let meta_path = maps_dir.join("metadata").join(format!("{stem}.json"));
                let meta: RkmMetadata =
                    serde_json::from_slice(&std::fs::read(meta_path).expect("meta"))
                        .expect("parse meta");
                let biomes: HashMap<String, Biome> = rsm
                    .manifest
                    .nodes
                    .iter()
                    .map(|n| (n.id.clone(), n.biome))
                    .collect();
                let game = Game::new(
                    "preview",
                    risk_core::GameMode::Conquest,
                    risk_core::GameConstants::default(),
                    risk_core::palette_preset(None),
                    vec![risk_core::LegacyFeatureFlag {
                        feature: Feature::Campaign,
                        enabled: true,
                    }],
                )
                .unwrap();
                let png = render_game_png_with_campaign(
                    &game,
                    &rkm.display_name,
                    &template,
                    &meta,
                    None,
                    &mut typo,
                    None,
                    Some(&biomes),
                )
                .expect("render preview");
                let _ = std::fs::write(out_dir.join(format!("biome-{stem}.png")), &png);
            }
        }
        assert_eq!(count, 17, "expected all 17 bundled .rsm maps");
    }
}
