pub mod campaign;
pub mod game;
pub mod legacy;
pub mod palettes;

pub use campaign::{
    biome_defense_bonus, compute_all_unsupplied, compute_all_unsupplied_with_campaign,
    compute_supply_status, compute_supply_status_with_allies, compute_supply_status_with_campaign,
    degrade_highest_tech, demolish_building, effective_building_cost, effective_nuke_cost,
    effective_rail_cost, effective_strike_cost, execute_bombing_strike, execute_nuclear_strike,
    execute_spy_op, max_spy_center_level, on_territory_captured, repair_all_buildings,
    research_tech, tick_nation_campaign_turn, tick_nation_supply, upgrade_building, BuildingKind,
    BuildingState, CampaignAttack, CampaignState, CampaignTurnReport, NationEconomy, NationTech,
    NukeOutcome, NukeTier, SettlementState, SettlementTier, SpyAction, SpyOutcome, StrikeOutcome,
    SupplyStatus, TechBranch, BASE_AMMO_PER_TURN, BOMBER_FUNDS_COST, BOMBER_MANPOWER_COST,
    CITY_FUNDS_COST, MAX_AMMO, MAX_ATTACK_SIDES, MAX_DEFENSE_SIDES, METROPOLIS_FUNDS_COST,
    NUKE_BOMBER_AMMO_COST, NUKE_BOMBER_FUNDS_COST, NUKE_BOMBER_MANPOWER_COST,
    NUKE_MISSILE_AMMO_COST, NUKE_MISSILE_FUNDS_COST, NUKE_MISSILE_MANPOWER_COST,
    NUKE_STEALTH_AMMO_COST, NUKE_STEALTH_FUNDS_COST, NUKE_STEALTH_MANPOWER_COST, RAIL_FUNDS_COST,
    RAIL_MANPOWER_COST, RESEARCH_LV2_FUNDS_COST, RESEARCH_LV3_FUNDS_COST,
    SETTLEMENT_AUTO_UPGRADE_TURNS, SILO_UPKEEP_PER_TURN, SPY_COUNTER_INTEL_FUNDS_COST,
    SPY_COUNTER_INTEL_MANPOWER_COST, SPY_INTEL_FUNDS_COST, SPY_INTEL_MANPOWER_COST,
    SPY_LV2_FUNDS_COST, SPY_LV3_FUNDS_COST, SPY_SABOTAGE_RESEARCH_FUNDS_COST,
    SPY_SABOTAGE_RESEARCH_MANPOWER_COST, SPY_SABOTAGE_TILE_FUNDS_COST,
    SPY_SABOTAGE_TILE_MANPOWER_COST, STARTING_AMMO, STRIKE_AMMO_COST, SUPPLY_COLLAPSE_TURNS,
    TECH_LV1_COST, TECH_LV2_COST, TECH_LV3_COST, TOWN_FUNDS_COST,
};

pub use game::{
    AllianceEvent, AllianceStatus, AttackResolver, BlitzAttack, BlitzPocketEvent, ClaimEvent,
    ClaimOverride, Dice, EndReason, Game, GameError, GiveEvent, StandardAttack, TurnOrder,
    UpdateEvent,
};
pub use legacy::{
    Feature, GameConstants, GameMode, GamePhase, LegacyAlliance, LegacyClaim,
    LegacyClaimedTerritory, LegacyColor, LegacyFeatureFlag, LegacyInstant, LegacyNation,
    LegacyPalette, LegacyPlayer, LegacySave, LegacyTerritoryIdentity, StringId, TerritoryType,
    MODE_TYPE_BLITZKRIEG, MODE_TYPE_BRAWL, MODE_TYPE_CONQUEST, MODE_TYPE_REGICIDE,
};
pub use palettes::{
    decode_any_palette_bytes, decode_rkp_bytes, decode_rsp_bytes, default_border_color,
    default_connection_color, default_land_color, default_territory_color, default_text_color,
    default_water_color, desatur8, encode_rsp_bytes, gothic6, original16, palette_preset,
    parse_hex_rgb, pollen8, rgb_to_hex, rsp_from_palette, standard16, RspColor, RspPalette,
    RSP_FORMAT, RSP_VERSION,
};

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use risk_map::{decode_any_map, AdjacencyTable};
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = dir
            .ancestors()
            .nth(2)
            .expect("crates/risk-core must sit under workspace root.");
        root.to_path_buf()
    }

    fn load_europe_adj() -> AdjacencyTable {
        let bytes = std::fs::read(repo_root().join("res/maps/europe.rsm")).expect("europe.rsm");
        let map = decode_any_map(&bytes)
            .expect("decode europe.rsm")
            .to_rkm_map();
        AdjacencyTable::from_map(&map)
    }

    fn two_player_palette() -> LegacyPalette {
        let c = |order: i32, name: &str, r: u8, g: u8, b: u8| LegacyColor {
            order,
            name: name.to_owned(),
            r,
            g,
            b,
        };
        LegacyPalette {
            name: "Test".to_owned(),
            text_color: c(i32::MIN, "Text", 116, 79, 40),
            border_color: c(i32::MIN, "Border", 116, 79, 40),
            territory_color: c(i32::MIN, "Territory", 224, 219, 227),
            land_color: c(i32::MIN, "Land", 200, 183, 173),
            water_color: c(i32::MIN, "Water", 192, 163, 146),
            connection_color: c(i32::MIN, "Connection", 148, 125, 111),
            sorted_color_set: vec![
                c(0, "Salmon", 255, 140, 150),
                c(1, "Lavender", 155, 120, 190),
            ],
        }
    }

    fn conquest_fixture_save() -> LegacySave {
        let palette = two_player_palette();
        let constants = GameConstants {
            maximum_players: 2,
            ..Default::default()
        };
        let mut game = Game::new(
            "100",
            GameMode::Conquest,
            constants,
            palette.clone(),
            vec![],
        )
        .expect("new game");
        game.select_map("europe").expect("select map");
        game.add_player("1", "0kogg").expect("add player 1");
        game.add_player("2", "ddwmv").expect("add player 2");
        game.create_nation(&palette.sorted_color_set[0], "1")
            .expect("nation 1");
        game.create_nation(&palette.sorted_color_set[1], "2")
            .expect("nation 2");

        // determinism override 1: fixed nation IDs (kills Uuid::new_v4 randomness)
        game.nations[0].identifier.id = "n1".to_owned();
        game.nations[1].identifier.id = "n2".to_owned();
        let n1_id = game.nations[0].identifier.clone();
        let n2_id = game.nations[1].identifier.clone();

        // claims via direct pushes.
        // chosen over game.claim() as it's subject to per-turn allowance, phase rules, RNG and timestamp bumps.
        // direct legacyClaim pushes are quote-unquote "established pattern in this codebase's tests" (Muse Ember 1.1)
        // (regicide test line ~240, render tests) and are explicit + deterministic.
        game.claims.push(LegacyClaim {
            identifier: n1_id.clone(),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "10L".to_owned(),
                },
                territory_type: TerritoryType::Capital,
            },
        });
        game.claims.push(LegacyClaim {
            identifier: n1_id.clone(),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "11L".to_owned(),
                },
                territory_type: TerritoryType::Plain,
            },
        });
        game.claims.push(LegacyClaim {
            identifier: n2_id.clone(),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "12F".to_owned(),
                },
                territory_type: TerritoryType::Capital,
            },
        });
        game.claims.push(LegacyClaim {
            identifier: n2_id.clone(),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "1F".to_owned(),
                },
                territory_type: TerritoryType::Plain,
            },
        });

        game.phase = GamePhase::Active;
        game.creation_time = LegacyInstant {
            seconds: 1_700_000_000,
            nanos: 0,
        };
        game.updated_time = LegacyInstant {
            seconds: 1_700_000_000,
            nanos: 0,
        };
        game.to_legacy_save()
    }

    struct AlwaysWin;
    impl AttackResolver for AlwaysWin {
        fn success(
            &self,
            _a: &str,
            _d: &str,
            _t: &str,
            _adj: &AdjacencyTable,
            _c: &[LegacyClaim],
            _k: GameConstants,
            _rng: &mut impl rand::Rng,
        ) -> bool {
            true
        }
    }

    #[test]
    fn round_trips_conquest_fixture_and_preserves_state() {
        let path = repo_root().join("tests/fixtures/conquest.json");
        let raw = std::fs::read_to_string(&path).expect("read conquest.json");
        let save: LegacySave = serde_json::from_str(&raw).expect("deserialize conquest.json");
        assert_eq!(save, conquest_fixture_save(), "committed fixture drifted from the builder, regenerate the file or repair the builder.");

        let game = Game::from_legacy_save(save.clone()).expect("build game");
        assert_eq!(game.identifier.id, "100");
        assert_eq!(game.mode, GameMode::Conquest);
        assert_eq!(game.phase, GamePhase::Active);
        assert_eq!(game.map_codename, "europe");
        assert_eq!(game.players.len(), 2);
        assert_eq!(game.nations.len(), 2);
        assert_eq!(game.claims.len(), 4);

        let reencoded = serde_json::to_string(&game.to_legacy_save()).expect("serialize");
        let reparsed: LegacySave = serde_json::from_str(&reencoded).expect("reparse");
        assert_eq!(save, reparsed);
    }

    #[test]
    fn alliance_status_is_read_only() {
        let palette = two_player_palette();
        let constants = GameConstants {
            maximum_players: 2,
            ..Default::default()
        };
        let mut game = Game::new(
            "g1",
            GameMode::Conquest,
            constants,
            palette.clone(),
            vec![LegacyFeatureFlag {
                feature: Feature::Alliances,
                enabled: true,
            }],
        )
        .unwrap();
        let adj = load_europe_adj();
        game.select_map("europe").unwrap();
        game.add_player("1", "A").unwrap();
        game.add_player("2", "B").unwrap();
        let n1 = game
            .create_nation(&palette.sorted_color_set[0], "1")
            .unwrap();
        let n2 = game
            .create_nation(&palette.sorted_color_set[1], "2")
            .unwrap();
        let mut rng = StdRng::seed_from_u64(42);
        game.claim(
            &n1.identifier.id,
            &["10A".into()],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.claim(
            &n2.identifier.id,
            &["10B".into()],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.start(TurnOrder::Standard, false, false, &mut rng)
            .unwrap();

        let before = game.updated_time;
        assert_eq!(
            game.alliance_status(&n1.identifier.id, &n2.identifier.id),
            AllianceStatus::None
        );
        assert_eq!(game.updated_time, before);
    }

    #[test]
    fn regicide_defeats_on_capital_loss_while_conquest_relocates() {
        let bytes = std::fs::read(repo_root().join("res/maps/checkerboard.rsm")).unwrap();
        let map = decode_any_map(&bytes).unwrap().to_rkm_map();
        let adj = AdjacencyTable::from_map(&map);
        let t1 = map.vertices[0].id.clone();
        let t2 = adj.neighbors(&t1).unwrap().iter().next().unwrap().clone();
        let t3 = adj
            .neighbors(&t2)
            .unwrap()
            .iter()
            .find(|x| *x != &t1)
            .unwrap()
            .clone();

        for mode in [GameMode::Conquest, GameMode::Regicide] {
            let palette = two_player_palette();
            let constants = GameConstants {
                maximum_players: 2,
                ..Default::default()
            };
            let mut game = Game::new("g", mode, constants, palette.clone(), vec![]).unwrap();
            let mut rng = StdRng::seed_from_u64(7);
            game.select_map("checkerboard").unwrap();
            game.add_player("1", "A").unwrap();
            game.add_player("2", "B").unwrap();
            let n1 = game
                .create_nation(&palette.sorted_color_set[0], "1")
                .unwrap();
            let n2 = game
                .create_nation(&palette.sorted_color_set[1], "2")
                .unwrap();
            game.claim(
                &n1.identifier.id,
                std::slice::from_ref(&t1),
                ClaimOverride::None,
                &adj,
                &AlwaysWin,
                &mut rng,
            )
            .unwrap();
            game.claim(
                &n2.identifier.id,
                std::slice::from_ref(&t2),
                ClaimOverride::None,
                &adj,
                &AlwaysWin,
                &mut rng,
            )
            .unwrap();
            game.start(TurnOrder::Standard, false, false, &mut rng)
                .unwrap();

            // Give defender a second plain territory t3.
            game.claims.push(LegacyClaim {
                identifier: n2.identifier.clone(),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: t3.clone(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            });

            // Attacker captures defender's capital t2.
            game.claim(
                &n1.identifier.id,
                std::slice::from_ref(&t2),
                ClaimOverride::None,
                &adj,
                &AlwaysWin,
                &mut rng,
            )
            .unwrap();
            let ev = game.update(true, &adj).unwrap();
            if mode == GameMode::Regicide {
                assert_eq!(ev.end_reason, EndReason::Defeat);
                assert_eq!(game.phase, GamePhase::Ended);
            } else {
                assert_eq!(ev.end_reason, EndReason::None);
                assert_eq!(game.phase, GamePhase::Active);
                let relocated = game.claim_by_territory(&t3).unwrap();
                assert_eq!(relocated.territory.territory_type, TerritoryType::Capital);
            }
        }
    }

    #[test]
    fn upstream_palette_presets_and_rkp_decoder() {
        assert_eq!(standard16().sorted_color_set.len(), 16);
        assert_eq!(original16().sorted_color_set.len(), 16);
        assert_eq!(desatur8().sorted_color_set.len(), 8);
        assert_eq!(pollen8().sorted_color_set.len(), 8);
        assert_eq!(gothic6().sorted_color_set.len(), 6);
        assert_eq!(palette_preset(Some("original")).name, "Original-16");
        assert_eq!(palette_preset(Some("desatur")).name, "Desatur-8");
        assert_eq!(palette_preset(Some("pollen")).name, "Pollen-8");
        assert_eq!(palette_preset(Some("gothic")).name, "Gothic-6");
        assert_eq!(original16().sorted_color_set[13].name, "Tenné");

        // Legacy players.json format
        let raw = std::fs::read(repo_root().join("res/colors/players.json")).unwrap();
        let decoded = decode_rkp_bytes(&raw).expect("decode legacy rkp");
        assert_eq!(decoded.sorted_color_set.len(), 16);
        assert_eq!(decoded.sorted_color_set[0].name, "Salmon");

        // Modern RkpPalette JSON format
        let modern = serde_json::to_vec(&gothic6()).unwrap();
        let reparsed = decode_rkp_bytes(&modern).expect("decode modern rkp");
        assert_eq!(reparsed, gothic6());
    }

    #[test]
    fn rsp_round_trips_and_validates() {
        let base = standard16();
        let bytes = encode_rsp_bytes(&base).expect("encode rsp");
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("\"format\": \"rsp\""));
        assert!(text.contains("#FF8C96"));

        let decoded = decode_rsp_bytes(&bytes).expect("decode rsp");
        assert_eq!(decoded, base);

        // Auto-detector accepts .rsp and .rkp cleanly.
        assert_eq!(decode_any_palette_bytes(&bytes).unwrap(), base);
        let rkp = serde_json::to_vec(&gothic6()).unwrap();
        assert_eq!(decode_any_palette_bytes(&rkp).unwrap(), gothic6());

        // Shorthand #RGB works and bad version/hex are rejected.
        assert_eq!(parse_hex_rgb("#f8a").unwrap(), (0xFF, 0x88, 0xAA));
        assert!(parse_hex_rgb("#ZZZZZZ").is_err());

        let mut bad = rsp_from_palette(&gothic6());
        bad.version = 2;
        assert!(bad.to_legacy_palette().is_err());
    }

    #[test]
    fn brawl_caps_claims_at_one_until_map_is_full() {
        let bytes = std::fs::read(repo_root().join("res/maps/checkerboard.rsm")).unwrap();
        let map = decode_any_map(&bytes).unwrap().to_rkm_map();
        let adj = AdjacencyTable::from_map(&map);
        let palette = two_player_palette();
        let constants = GameConstants {
            maximum_players: 2,
            initial_claim_amount: 3,
            ..Default::default()
        };
        let mut game = Game::new("b", GameMode::Brawl, constants, palette.clone(), vec![]).unwrap();
        let mut rng = StdRng::seed_from_u64(1);
        game.select_map("checkerboard").unwrap();
        game.add_player("1", "A").unwrap();
        game.add_player("2", "B").unwrap();
        let n1 = game
            .create_nation(&palette.sorted_color_set[0], "1")
            .unwrap();
        let n2 = game
            .create_nation(&palette.sorted_color_set[1], "2")
            .unwrap();
        let t1 = map.vertices[0].id.clone();
        let t2 = map.vertices[1].id.clone();
        game.claim(
            &n1.identifier.id,
            &[t1],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.claim(
            &n2.identifier.id,
            &[t2],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.start(TurnOrder::Standard, false, false, &mut rng)
            .unwrap();

        assert_eq!(game.allowed_claim_amount(&n1.identifier.id, &adj), 1);
    }

    #[test]
    fn allied_victory_triggers_when_all_nations_mutually_ally() {
        let adj = load_europe_adj();
        let palette = two_player_palette();
        let constants = GameConstants {
            maximum_players: 2,
            ..Default::default()
        };
        let mut game = Game::new(
            "a",
            GameMode::Conquest,
            constants,
            palette.clone(),
            vec![LegacyFeatureFlag {
                feature: Feature::Alliances,
                enabled: true,
            }],
        )
        .unwrap();
        let mut rng = StdRng::seed_from_u64(2);
        game.select_map("europe").unwrap();
        game.add_player("1", "A").unwrap();
        game.add_player("2", "B").unwrap();
        let n1 = game
            .create_nation(&palette.sorted_color_set[0], "1")
            .unwrap();
        let n2 = game
            .create_nation(&palette.sorted_color_set[1], "2")
            .unwrap();
        game.claim(
            &n1.identifier.id,
            &["10A".into()],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.claim(
            &n2.identifier.id,
            &["10B".into()],
            ClaimOverride::None,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        game.start(TurnOrder::Standard, false, false, &mut rng)
            .unwrap();

        let e1 = game.ally(&n1.identifier.id, &n2.identifier.id).unwrap();
        assert_eq!(e1.status, AllianceStatus::Outgoing);
        assert_eq!(e1.end_reason, EndReason::None);

        let e2 = game.ally(&n2.identifier.id, &n1.identifier.id).unwrap();
        assert_eq!(e2.status, AllianceStatus::Complete);
        assert_eq!(e2.end_reason, EndReason::AlliedVictory);
        assert_eq!(game.phase, GamePhase::Ended);
    }

    #[test]
    fn setup_expiry_messages_fire_after_two_hours() {
        let mut game = Game::new(
            "exp",
            GameMode::Conquest,
            GameConstants {
                maximum_players: 6,
                ..Default::default()
            },
            gothic6(),
            vec![],
        )
        .unwrap();
        game.creation_time = LegacyInstant {
            seconds: 1_000,
            nanos: 0,
        };
        game.updated_time = LegacyInstant {
            seconds: 1_000,
            nanos: 0,
        };

        assert_eq!(game.setup_expiry_message(1_000 + 7_199), None);
        assert_eq!(
            game.setup_expiry_message(1_000 + 7_200),
            Some("Round ended because no one joined it in 2 hours.")
        );

        game.add_player("1", "Alice").unwrap();
        game.updated_time = LegacyInstant {
            seconds: 2_000,
            nanos: 0,
        };
        assert_eq!(game.setup_expiry_message(2_000 + 7_199), None);
        assert_eq!(
            game.setup_expiry_message(2_000 + 7_200),
            Some("Round ended because it was not started after 2 hours.")
        );

        game.phase = GamePhase::Active;
        assert_eq!(game.setup_expiry_message(999_999), None);
    }

    #[test]
    fn campaign_supply_bfs_collapse_airport_and_terrain_bonus() {
        use risk_map::{Biome, Border, RkmMap, Territory};
        let mk_map = |edges: Vec<(&str, &str)>| {
            let vertices = ["A", "B", "C", "D"]
                .into_iter()
                .map(|id| Territory {
                    id: id.to_owned(),
                    nuclei: vec![],
                })
                .collect();
            let edges = edges
                .into_iter()
                .map(|(a, b)| Border {
                    from: a.to_owned(),
                    to: b.to_owned(),
                })
                .collect();
            let rkm = RkmMap {
                codename: "test".to_owned(),
                display_name: "Test".to_owned(),
                author: "Test".to_owned(),
                vertices,
                edges,
                base_layer_png: vec![],
                text_layer_png: None,
                checksum: [0; 64],
            };
            AdjacencyTable::from_map(&rkm)
        };
        // A-B-C-D chain; nation 1 owns A (Capital), C, D while nation 2 owns B (cuts C and D off).
        let adj = mk_map(vec![("A", "B"), ("B", "C"), ("C", "D")]);
        let mk_claim = |nid: &str, tid: &str, ttype: TerritoryType| LegacyClaim {
            identifier: StringId::new(nid),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: ttype,
            },
        };
        let mut claims = vec![
            mk_claim("n1", "A", TerritoryType::Capital),
            mk_claim("n2", "B", TerritoryType::Plain),
            mk_claim("n1", "C", TerritoryType::Plain),
            mk_claim("n1", "D", TerritoryType::Plain),
        ];

        let st = compute_supply_status("n1", &claims, &adj);
        assert!(st.supplied.contains("A"));
        assert!(st.unsupplied.contains("C"));
        assert!(st.unsupplied.contains("D"));

        // Protect D alone (separate enclave with no edge to C) so C collapses after 3 ticks while D stays owned.
        let adj_split = mk_map(vec![("A", "B"), ("B", "C")]);
        let mut cstate = CampaignState::default();
        cstate.protected_territories.insert("D".to_owned());
        assert!(tick_nation_supply("n1", &mut claims, &mut cstate, &adj_split).is_empty());
        assert!(tick_nation_supply("n1", &mut claims, &mut cstate, &adj_split).is_empty());
        let collapsed = tick_nation_supply("n1", &mut claims, &mut cstate, &adj_split);
        assert_eq!(collapsed, vec!["C".to_owned()]);
        assert!(claims
            .iter()
            .any(|c| c.territory.identity.raw_value == "D" && c.identifier.id == "n1"));
        assert!(!claims.iter().any(|c| c.territory.identity.raw_value == "C"));

        // Terrain bonuses match spec order.
        assert_eq!(biome_defense_bonus(Biome::Plains), 0);
        assert_eq!(biome_defense_bonus(Biome::Forest), 1);
        assert_eq!(biome_defense_bonus(Biome::Hills), 2);
        assert_eq!(biome_defense_bonus(Biome::Mountain), 3);
        assert_eq!(biome_defense_bonus(Biome::Urban), 1);
        assert_eq!(biome_defense_bonus(Biome::Desert), 0);

        // Save round-trip preserves CampaignState inside extra["campaign"] when non-empty.
        let mut game = Game::new(
            "camp1",
            GameMode::Conquest,
            GameConstants {
                maximum_players: 6,
                ..Default::default()
            },
            gothic6(),
            vec![LegacyFeatureFlag {
                feature: Feature::Campaign,
                enabled: true,
            }],
        )
        .unwrap();
        game.campaign.disconnected_turns.insert("C".to_owned(), 2);
        game.campaign.protected_territories.insert("D".to_owned());
        let save = game.to_legacy_save();
        assert!(save.extra.contains_key("campaign"));
        let reloaded = Game::from_legacy_save(save).unwrap();
        assert_eq!(reloaded.campaign, game.campaign);
        assert!(reloaded.is_feature_enabled(Feature::Campaign));

        // Classic games without CampaignState omit "campaign" completely.
        let plain = Game::new(
            "plain1",
            GameMode::Conquest,
            GameConstants {
                maximum_players: 6,
                ..Default::default()
            },
            gothic6(),
            vec![],
        )
        .unwrap();
        assert!(!plain.to_legacy_save().extra.contains_key("campaign"));
    }

    #[test]
    fn campaign_economy_settlements_airports_rails_and_bombing() {
        use risk_map::{Border, RkmMap, Territory};
        let vertices = ["A", "B", "C", "D"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = vec![("A", "B"), ("B", "C"), ("C", "D")]
            .into_iter()
            .map(|(a, b)| Border {
                from: a.to_owned(),
                to: b.to_owned(),
            })
            .collect();
        let adj = AdjacencyTable::from_map(&RkmMap {
            codename: "test".to_owned(),
            display_name: "Test".to_owned(),
            author: "Test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        });
        let mk_claim = |nid: &str, tid: &str, ttype: TerritoryType| LegacyClaim {
            identifier: StringId::new(nid),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: ttype,
            },
        };
        let mut claims = vec![
            mk_claim("n1", "A", TerritoryType::Capital),
            mk_claim("n2", "B", TerritoryType::Plain),
            mk_claim("n1", "C", TerritoryType::Plain),
            mk_claim("n1", "D", TerritoryType::Plain),
        ];

        // Undamaged Airport on D supplies the entire connected enclave (C and D).
        let mut state = CampaignState::default();
        state.buildings.insert(
            "D".to_owned(),
            BuildingState {
                kind: BuildingKind::Airport,
                level: 1,
                damaged: false,
            },
        );
        let st = compute_supply_status_with_campaign("n1", &claims, &adj, Some(&state));
        assert!(st.unsupplied.is_empty());

        // Damaging the Airport cuts off both C and D.
        state.buildings.get_mut("D").unwrap().damaged = true;
        let st_dmg = compute_supply_status_with_campaign("n1", &claims, &adj, Some(&state));
        assert!(st_dmg.unsupplied.contains("C"));
        assert!(st_dmg.unsupplied.contains("D"));

        // Player-built Rail between A and C reconnects both C and D across the gap.
        state.rails.insert(CampaignState::normalize_rail("A", "C"));
        let st_rail = compute_supply_status_with_campaign("n1", &claims, &adj, Some(&state));
        assert!(st_rail.unsupplied.is_empty());

        // Settlement growth + capture degradation + factory income + repair cost.
        state.settlements.insert(
            "A".to_owned(),
            SettlementState {
                tier: SettlementTier::Town,
                turns_held: SETTLEMENT_AUTO_UPGRADE_TURNS - 1,
            },
        );
        state.buildings.insert(
            "A".to_owned(),
            BuildingState {
                kind: BuildingKind::Factory,
                level: 1,
                damaged: false,
            },
        );
        assert_eq!(state.calc_income("n1", &claims), 2 + 2 + 5);
        assert_eq!(state.calc_manpower("n1", &claims), 10 + 10);
        assert_eq!(BuildingKind::Factory.repair_cost(), 6);

        let mut rng = StdRng::seed_from_u64(42);
        let report = tick_nation_campaign_turn("n1", &mut claims, &mut state, &adj, &mut rng);
        assert_eq!(
            report.upgraded_settlements,
            vec![("A".to_owned(), SettlementTier::City)]
        );
        assert_eq!(state.settlements["A"].tier, SettlementTier::City);
        assert_eq!(state.calc_manpower("n1", &claims), 10 + 12 + 2);

        // Capturing A degrades City -> Town and marks Factory damaged.
        on_territory_captured(&mut state, "A");
        assert_eq!(state.settlements["A"].tier, SettlementTier::Town);
        assert!(state.buildings["A"].damaged);

        // Bombing strike deducts funds/manpower and returns Ok (Hit or Intercepted).
        state.economy_mut("n2").funds = BOMBER_FUNDS_COST;
        state.economy_mut("n2").manpower = BOMBER_MANPOWER_COST;
        let outcome = execute_bombing_strike("n2", "n1", "C", &claims, &mut state, &adj, &mut rng)
            .expect("bombing strike");
        assert_eq!(state.economy["n2"].funds, 0);
        assert!(matches!(
            outcome,
            StrikeOutcome::Hit { .. } | StrikeOutcome::Intercepted
        ));
    }

    #[test]
    fn twilight_concentrated_attacks_demolish_repair_research_nukes_and_leave_cleanup() {
        use risk_map::{Border, RkmMap, Territory};

        let vertices = ["A", "B", "C", "D", "E"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = [("A", "B"), ("B", "C"), ("B", "D"), ("C", "E"), ("D", "E")]
            .into_iter()
            .map(|(a, b)| Border {
                from: a.to_owned(),
                to: b.to_owned(),
            })
            .collect();
        let map = RkmMap {
            codename: "twilight-test".to_owned(),
            display_name: "Twilight Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        };
        let adj = AdjacencyTable::from_map(&map);

        let mut game = Game::new(
            "g-tw",
            GameMode::Conquest,
            GameConstants::default(),
            palette_preset(None),
            vec![LegacyFeatureFlag {
                feature: Feature::Campaign,
                enabled: true,
            }],
        )
        .unwrap();
        game.map_codename = "twilight-test".to_owned();
        let pal = game.palette.clone();
        game.add_player("p1", "Red").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Blue").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();

        game.claims = vec![
            LegacyClaim {
                identifier: StringId::new(n1.clone()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: "A".to_owned(),
                    },
                    territory_type: TerritoryType::Capital,
                },
            },
            LegacyClaim {
                identifier: StringId::new(n1.clone()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: "B".to_owned(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            },
            LegacyClaim {
                identifier: StringId::new(n2.clone()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: "C".to_owned(),
                    },
                    territory_type: TerritoryType::Capital,
                },
            },
            LegacyClaim {
                identifier: StringId::new(n2.clone()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: "D".to_owned(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            },
            LegacyClaim {
                identifier: StringId::new(n2.clone()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: "E".to_owned(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            },
        ];
        game.phase = GamePhase::Active;

        // 1. Demolish refunds 50% and frees the building slot.
        game.campaign.buildings.insert(
            "A".to_owned(),
            BuildingState {
                kind: BuildingKind::CommandPost,
                level: 1,
                damaged: true,
            },
        );
        game.campaign.economy_mut(&n1).funds = 0;
        let (kind, refund) = demolish_building(&mut game.campaign, &n1, "A", &game.claims).unwrap();
        assert_eq!(kind, BuildingKind::CommandPost);
        assert_eq!(refund, 4);
        assert!(!game.campaign.buildings.contains_key("A"));

        // 2. RepairAll repairs multiple damaged buildings cleanly.
        game.campaign.buildings.insert(
            "A".to_owned(),
            BuildingState {
                kind: BuildingKind::Fort,
                level: 1,
                damaged: true,
            },
        );
        game.campaign.buildings.insert(
            "B".to_owned(),
            BuildingState {
                kind: BuildingKind::RepairDepot,
                level: 1,
                damaged: true,
            },
        );
        game.campaign.economy_mut(&n1).funds = 10; // Fort(5) + RepairDepot(5)
        let (cnt, spent) = repair_all_buildings(&mut game.campaign, &n1, &game.claims).unwrap();
        assert_eq!((cnt, spent), (2, 10));
        assert!(!game.campaign.buildings["A"].damaged);
        assert!(!game.campaign.buildings["B"].damaged);

        // 3. RepairDepot auto-repairs 1 adjacent damaged building on tick.
        game.campaign.buildings.get_mut("A").unwrap().damaged = true;
        let mut rng = StdRng::seed_from_u64(7);
        let report =
            tick_nation_campaign_turn(&n1, &mut game.claims, &mut game.campaign, &adj, &mut rng);
        assert_eq!(report.auto_repaired, vec!["A".to_owned()]);
        assert!(!game.campaign.buildings["A"].damaged);

        // 4. ResearchCenter upgrades Lv1 -> Lv2 -> Lv3 Silo, pays upkeep, degrades on capture.
        game.campaign.buildings.insert(
            "A".to_owned(),
            BuildingState {
                kind: BuildingKind::ResearchCenter,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.economy_mut(&n1).funds = 100;
        let (_, lv, _) = upgrade_building(&mut game.campaign, &n1, "A", &game.claims).unwrap();
        assert_eq!(lv, 2);
        let (_, lv, _) = upgrade_building(&mut game.campaign, &n1, "A", &game.claims).unwrap();
        assert_eq!(lv, 3);
        let report =
            tick_nation_campaign_turn(&n1, &mut game.claims, &mut game.campaign, &adj, &mut rng);
        assert_eq!(report.upkeep_paid, SILO_UPKEEP_PER_TURN);

        // 5. Nuclear Missile detonates across target + all adjacent defender tiles.
        game.campaign.settlements.insert(
            "C".to_owned(),
            SettlementState {
                tier: SettlementTier::Metropolis,
                turns_held: 0,
            },
        );
        game.campaign.buildings.insert(
            "D".to_owned(),
            BuildingState {
                kind: BuildingKind::Factory,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.economy_mut(&n1).funds = 100;
        game.campaign.economy_mut(&n1).manpower = 40;
        let out = execute_nuclear_strike(
            &n1,
            &n2,
            "C",
            NukeTier::Missile,
            &game.claims,
            &mut game.campaign,
            &adj,
            &mut rng,
        )
        .unwrap();
        match out {
            NukeOutcome::Detonated {
                affected,
                claim_penalty,
                ..
            } => {
                assert!(affected.contains(&"C".to_owned()));
                assert!(affected.contains(&"E".to_owned()));
                assert_eq!(claim_penalty, 2);
                assert_eq!(game.campaign.settlements["C"].tier, SettlementTier::City);
            }
            NukeOutcome::Intercepted => panic!("unshielded missile should hit 100%"),
        }

        // Capture degrades ResearchCenter Lv3 -> Lv2 and damages it.
        on_territory_captured(&mut game.campaign, "A");
        assert_eq!(game.campaign.buildings["A"].level, 2);
        assert!(game.campaign.buildings["A"].damaged);

        // 6. Concentrated attacks allow stacking enemy tile C in Campaign mode.
        let allowed = game.allowed_claim_amount(&n1, &adj) as usize;
        assert!(allowed >= 1);
        let stacked = vec!["C".to_owned(); allowed];
        let _ = game
            .claim(
                &n1,
                &stacked,
                ClaimOverride::None,
                &adj,
                &StandardAttack,
                &mut rng,
            )
            .expect("concentrated attack succeeds");

        // 7. Leaving/kicking a player cleans up their buildings, settlements, rails, economy.
        game.campaign
            .rails
            .insert(CampaignState::normalize_rail("D", "E"));
        game.campaign.buildings.insert(
            "E".to_owned(),
            BuildingState {
                kind: BuildingKind::Fort,
                level: 1,
                damaged: false,
            },
        );
        game.remove_player("p2").unwrap();
        assert!(!game.campaign.buildings.contains_key("E"));
        assert!(!game.campaign.economy.contains_key(&n2));
        assert!(game.campaign.rails.is_empty());

        // 8. Unified tech tree, civilian population bonus, and generous ammo + AmmoCamp.
        game.campaign.buildings.insert(
            "A".to_owned(),
            BuildingState {
                kind: BuildingKind::ResearchCenter,
                level: 3,
                damaged: false,
            },
        );
        game.campaign.buildings.insert(
            "B".to_owned(),
            BuildingState {
                kind: BuildingKind::AmmoCamp,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.economy_mut(&n1).funds = 100;
        let (br, lv, cost) =
            research_tech(&mut game.campaign, &n1, TechBranch::Military, &game.claims).unwrap();
        assert_eq!((br, lv, cost), (TechBranch::Military, 1, TECH_LV1_COST));
        assert_eq!(
            effective_building_cost(&game.campaign, &n1, BuildingKind::CommandPost),
            6
        );
        assert_eq!(
            effective_strike_cost(&game.campaign, &n1),
            BOMBER_FUNDS_COST - 2
        );
        let (_, _, _) =
            research_tech(&mut game.campaign, &n1, TechBranch::Industry, &game.claims).unwrap();
        let ammo_inc = game.campaign.calc_ammo_income(&n1, &game.claims);
        assert!(ammo_inc >= BASE_AMMO_PER_TURN + 8);
        assert!(game.campaign.calc_population(&n1, &game.claims) >= 10);

        // 9. Espionage (SpyCenter Lv1->Lv3, CounterIntel, ops limit) + Stealth Missile + research loss.
        game.campaign.buildings.insert(
            "B".to_owned(),
            BuildingState {
                kind: BuildingKind::SpyCenter,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.economy_mut(&n1).funds = 200;
        game.campaign.economy_mut(&n1).manpower = 40;
        game.campaign.economy_mut(&n1).ammo = 60;
        let (_, spy_lv, _) = upgrade_building(&mut game.campaign, &n1, "B", &game.claims).unwrap();
        assert_eq!(spy_lv, 2);
        assert_eq!(max_spy_center_level(&game.campaign, &n1, &game.claims), 2);
        // Re-add defender claim so we can test Stealth Missile & Spy ops.
        game.claims.push(LegacyClaim {
            identifier: StringId::new(n2.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: "E".to_owned(),
                },
                territory_type: TerritoryType::Plain,
            },
        });
        let ci = execute_spy_op(
            &n1,
            &n1,
            SpyAction::CounterIntel,
            None,
            &game.claims,
            &mut game.campaign,
            &mut rng,
        )
        .unwrap();
        assert_eq!(ci, SpyOutcome::CounterIntelActive { turns: 3 });

        // Upgrade Military to Lv3 and test Stealth Missile hitting a Research Center drops tech.
        game.campaign.economy_mut(&n1).tech.military = 3;
        game.campaign.economy_mut(&n2).tech.industry = 2;
        game.campaign.buildings.insert(
            "E".to_owned(),
            BuildingState {
                kind: BuildingKind::ResearchCenter,
                level: 2,
                damaged: false,
            },
        );
        let stealth = execute_nuclear_strike(
            &n1,
            &n2,
            "E",
            NukeTier::StealthMissile,
            &game.claims,
            &mut game.campaign,
            &adj,
            &mut rng,
        )
        .unwrap();
        assert!(matches!(stealth, NukeOutcome::Detonated { .. }));
        assert_eq!(game.campaign.tech_of(&n2).industry, 1);
    }

    struct AlwaysLose;
    impl AttackResolver for AlwaysLose {
        fn success(
            &self,
            _a: &str,
            _d: &str,
            _t: &str,
            _adj: &AdjacencyTable,
            _c: &[LegacyClaim],
            _k: GameConstants,
            _rng: &mut impl rand::Rng,
        ) -> bool {
            false
        }
    }

    fn test_graph(names: &[&str], pair_edges: &[(&str, &str)]) -> AdjacencyTable {
        use risk_map::{Border, RkmMap, Territory};
        let vertices = names
            .iter()
            .map(|id| Territory {
                id: (*id).to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = pair_edges
            .iter()
            .map(|(a, b)| Border {
                from: (*a).to_owned(),
                to: (*b).to_owned(),
            })
            .collect();
        let map = RkmMap {
            codename: "blitz-test".to_owned(),
            display_name: "Blitz Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        };
        AdjacencyTable::from_map(&map)
    }

    fn make_claim(nation_id: &str, territory_id: &str, kind: TerritoryType) -> LegacyClaim {
        LegacyClaim {
            identifier: StringId::new(nation_id),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: territory_id.to_owned(),
                },
                territory_type: kind,
            },
        }
    }

    #[test]
    fn blitzkrieg_save_snaking_capture_and_relocation() {
        let adj = test_graph(
            &["A", "B", "C", "D", "E"],
            &[("A", "B"), ("B", "C"), ("C", "D"), ("D", "E")],
        );
        let constants = GameConstants {
            initial_claim_amount: 3,
            claim_increase_threshold: 5,
            ..Default::default()
        };
        let mut game = Game::new(
            "g-blitz",
            GameMode::Blitzkrieg,
            constants,
            palette_preset(None),
            vec![],
        )
        .unwrap();
        game.map_codename = "blitz-test".to_owned();
        let pal = game.palette.clone();
        game.add_player("p1", "Red").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Blue").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();

        game.claims = vec![
            make_claim(&n1, "A", TerritoryType::Capital),
            make_claim(&n2, "B", TerritoryType::Capital),
            make_claim(&n2, "C", TerritoryType::Plain),
            make_claim(&n2, "D", TerritoryType::Plain),
            make_claim(&n2, "E", TerritoryType::Plain),
        ];
        game.phase = GamePhase::Active;

        // Round-trip save preserves Blitzkrieg mode.
        let json = serde_json::to_string(&game.to_legacy_save()).unwrap();
        let restored = Game::from_legacy_save(serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(restored.mode, GameMode::Blitzkrieg);

        // Allowed claim count counts reachable chain via snaking (3 instead of 1).
        assert_eq!(game.allowed_claim_amount(&n1, &adj), 3);

        // Non-contiguous jump (B, D without C) is rejected.
        let mut rng = StdRng::seed_from_u64(42);
        let jump_err = game.claim(
            &n1,
            &["B".to_owned(), "D".to_owned()],
            ClaimOverride::Exact,
            &adj,
            &AlwaysLose,
            &mut rng,
        );
        assert!(jump_err.is_err());

        // Snaking B -> C -> D succeeds even with AlwaysLose resolver.
        let ev = game
            .claim(
                &n1,
                &["B".to_owned(), "C".to_owned(), "D".to_owned()],
                ClaimOverride::None,
                &adj,
                &AlwaysLose,
                &mut rng,
            )
            .unwrap();
        assert_eq!(ev.won_claims.len(), 3);
        assert!(ev.defended_claims.is_empty());

        // Blue's capital relocated to E (the only remaining tile), so Blue survives.
        let blue_e = game.claim_by_territory("E").unwrap();
        assert_eq!(blue_e.identifier.id, n2);
        assert_eq!(blue_e.territory.territory_type, TerritoryType::Capital);

        // Auto override also snakes forward along a corridor.
        let auto_adj = test_graph(&["X", "Y", "Z"], &[("X", "Y"), ("Y", "Z")]);
        let mut auto_game = Game::new(
            "g-auto",
            GameMode::Blitzkrieg,
            GameConstants {
                initial_claim_amount: 2,
                ..Default::default()
            },
            palette_preset(None),
            vec![],
        )
        .unwrap();
        auto_game.map_codename = "blitz-test".to_owned();
        auto_game.add_player("p1", "Red").unwrap();
        auto_game
            .create_nation(&pal.sorted_color_set[0], "p1")
            .unwrap();
        auto_game.add_player("p2", "Blue").unwrap();
        auto_game
            .create_nation(&pal.sorted_color_set[1], "p2")
            .unwrap();
        let an1 = auto_game.nations[0].identifier.id.clone();
        auto_game.claims = vec![make_claim(&an1, "X", TerritoryType::Capital)];
        auto_game.phase = GamePhase::Active;
        let auto_ev = auto_game
            .claim(
                &an1,
                &[],
                ClaimOverride::Auto,
                &auto_adj,
                &BlitzAttack,
                &mut rng,
            )
            .unwrap();
        assert_eq!(auto_ev.free_claims.len(), 2);
    }

    #[test]
    fn blitzkrieg_pocket_annexation_majority_tie_and_airport() {
        // Pocket P1 is surrounded by 2 Red tiles (R1, R2) and 1 Green tile (G1) -> Red annexes.
        // Pocket P2 is surrounded by 1 Red tile (R3) and 1 Green tile (G2) -> tie -> neutral.
        // Pocket P3 is disconnected but has an undamaged Airport -> protected in Campaign.
        let adj = test_graph(
            &["BCAP", "P1", "R1", "R2", "G1", "P2", "R3", "G2", "P3", "R4"],
            &[
                ("P1", "R1"),
                ("P1", "R2"),
                ("P1", "G1"),
                ("P2", "R3"),
                ("P2", "G2"),
                ("P3", "R4"),
            ],
        );
        let mut game = Game::new(
            "g-pocket",
            GameMode::Blitzkrieg,
            GameConstants::default(),
            palette_preset(None),
            vec![LegacyFeatureFlag {
                feature: Feature::Campaign,
                enabled: true,
            }],
        )
        .unwrap();
        game.map_codename = "blitz-test".to_owned();
        let pal = game.palette.clone();
        game.add_player("p1", "Blue").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Red").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        game.add_player("p3", "Green").unwrap();
        game.create_nation(&pal.sorted_color_set[2], "p3").unwrap();
        let n_blue = game.nations[0].identifier.id.clone();
        let n_red = game.nations[1].identifier.id.clone();
        let n_green = game.nations[2].identifier.id.clone();

        game.claims = vec![
            make_claim(&n_blue, "BCAP", TerritoryType::Capital),
            make_claim(&n_blue, "P1", TerritoryType::Plain),
            make_claim(&n_blue, "P2", TerritoryType::Plain),
            make_claim(&n_blue, "P3", TerritoryType::Plain),
            make_claim(&n_red, "R1", TerritoryType::Capital),
            make_claim(&n_red, "R2", TerritoryType::Plain),
            make_claim(&n_red, "R3", TerritoryType::Plain),
            make_claim(&n_red, "R4", TerritoryType::Plain),
            make_claim(&n_green, "G1", TerritoryType::Capital),
            make_claim(&n_green, "G2", TerritoryType::Plain),
        ];
        game.campaign.buildings.insert(
            "P1".to_owned(),
            BuildingState {
                kind: BuildingKind::Factory,
                level: 1,
                damaged: false,
            },
        );
        game.campaign.buildings.insert(
            "P3".to_owned(),
            BuildingState {
                kind: BuildingKind::Airport,
                level: 1,
                damaged: false,
            },
        );
        game.phase = GamePhase::Active;

        let events = game.resolve_blitzkrieg_pockets(&n_blue, &adj);
        assert_eq!(events.len(), 2);

        // P1 annexed by Red (2 > 1); Factory transfers damaged via on_territory_captured.
        assert_eq!(game.claim_by_territory("P1").unwrap().identifier.id, n_red);
        assert!(game.campaign.buildings["P1"].damaged);

        // P2 tied (1 == 1); drops to neutral.
        assert!(game.claim_by_territory("P2").is_none());

        // P3 has an undamaged Airport; stays Blue.
        assert_eq!(game.claim_by_territory("P3").unwrap().identifier.id, n_blue);
    }

    #[test]
    fn allied_right_of_passage_and_give_territories() {
        // Linear chain: A1 -- B1 -- B2 -- N1 -- C1
        let adj = test_graph(
            &["A1", "B1", "B2", "N1", "C1"],
            &[("A1", "B1"), ("B1", "B2"), ("B2", "N1"), ("N1", "C1")],
        );
        let mut game = Game::new(
            "g-ally-transit",
            GameMode::Conquest,
            GameConstants::default(),
            palette_preset(None),
            vec![LegacyFeatureFlag {
                feature: Feature::Alliances,
                enabled: true,
            }],
        )
        .unwrap();
        game.map_codename = "ally-test".to_owned();
        let pal = game.palette.clone();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        game.add_player("p3", "Charlie").unwrap();
        game.create_nation(&pal.sorted_color_set[2], "p3").unwrap();
        let n_a = game.nations[0].identifier.id.clone();
        let n_b = game.nations[1].identifier.id.clone();
        let n_c = game.nations[2].identifier.id.clone();

        game.claims = vec![
            make_claim(&n_a, "A1", TerritoryType::Capital),
            make_claim(&n_b, "B1", TerritoryType::Capital),
            make_claim(&n_b, "B2", TerritoryType::Plain),
            make_claim(&n_c, "N1", TerritoryType::Plain),
            make_claim(&n_c, "C1", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;
        // Mutual alliance between Alice and Bob.
        game.ally(&n_a, &n_b).unwrap();
        game.ally(&n_b, &n_a).unwrap();

        // Alice is behind Bob's B1--B2 wall, yet N1 is claimable via Allied Right of Passage.
        let claimable = game.claimable_territories(&n_a, &adj);
        assert!(claimable.contains("N1"));
        assert!(!claimable.contains("B1"));
        assert!(!claimable.contains("B2"));

        // Alice still cannot attack/claim Bob's own tile B2.
        let mut rng = StdRng::seed_from_u64(42);
        let err = game
            .claim(
                &n_a,
                &["B2".to_owned()],
                ClaimOverride::Exact,
                &adj,
                &AlwaysWin,
                &mut rng,
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("allies"),
            "unexpected error: {err}"
        );

        // Alice CAN claim N1 through Bob's connected territories.
        game.claim(
            &n_a,
            &["N1".to_owned()],
            ClaimOverride::Exact,
            &adj,
            &AlwaysWin,
            &mut rng,
        )
        .unwrap();
        assert_eq!(game.claim_by_territory("N1").unwrap().identifier.id, n_a);

        // Bob cannot give away his capital B1.
        assert!(game
            .give_territories(&n_b, &n_a, &["B1".to_owned()])
            .is_err());

        // Bob CAN give non-capital B2 to Alice.
        let give_ev = game
            .give_territories(&n_b, &n_a, &["B2".to_owned()])
            .unwrap();
        assert_eq!(give_ev.transferred, vec!["B2".to_owned()]);
        assert_eq!(game.claim_by_territory("B2").unwrap().identifier.id, n_a);

        // Now Bob only owns 1 tile; cannot give away his last territory.
        assert!(game
            .give_territories(&n_b, &n_a, &["B1".to_owned()])
            .is_err());
    }
}
