pub mod campaign_icons;
pub mod encode;
pub mod graph;
pub mod template;
pub mod typography;
pub mod view;

use std::collections::HashMap;

use image::RgbaImage;
use risk_core::{Feature, Game, TerritoryType};
use risk_map::RkmMetadata;

pub use campaign_icons::{draw_campaign_icons, draw_campaign_rails};

pub use encode::{downscale, encode_png, golden_pixel_hash, MAP_TARGET_WIDTH};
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
    let mut rgba = template.new_base_buffer();

    let mut nation_colors: HashMap<&str, ([u8; 4], [u8; 4])> =
        HashMap::with_capacity(game.nations.len());
    for nation in &game.nations {
        let Some(color) = game.palette.color_by_id(nation.color_id) else {
            continue;
        };
        let fill = color.rgba();
        let mask_fill = adjust_capital_brightness_rgba(fill);
        nation_colors.insert(nation.identifier.id.as_str(), (fill, mask_fill));
    }

    for claim in &game.claims {
        let tid = claim.territory.identity.raw_value.as_str();
        let Some(&(fill, mask_fill)) = nation_colors.get(claim.identifier.id.as_str()) else {
            continue;
        };
        if !template.has_territory(tid) {
            continue;
        }
        if claim.territory.territory_type == TerritoryType::Capital {
            if let Some(mask) = capital_mask {
                template.fill_capital_territory(&mut rgba, tid, fill, mask_fill, mask);
            } else {
                template.fill_territory(&mut rgba, tid, fill);
            }
        } else if unsupplied.is_some_and(|set| set.contains(tid)) {
            template.fill_territory_hatched(&mut rgba, tid, fill);
        } else {
            template.fill_territory(&mut rgba, tid, fill);
        }
    }

    if game.is_feature_enabled(Feature::Campaign) && !game.campaign.is_empty() {
        let centroids = template.territory_centroids();
        draw_campaign_rails(
            &mut rgba,
            template.width,
            template.height,
            &game.campaign,
            &centroids,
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
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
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
        let png = render_game_png_with_supply(
            &game,
            &rkm.display_name,
            &template,
            &meta,
            None,
            &mut typo,
            Some(&unsupplied),
        )
        .expect("render campaign");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 20_000);
        let out_dir = root.join("heydan-rs/spike-out");
        let _ = std::fs::create_dir_all(&out_dir);
        let _ = std::fs::write(out_dir.join("campaign-europe.png"), &png);
    }
}
