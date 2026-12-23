pub mod atomic;
pub mod backup;
pub mod bundles;
pub mod configs;
pub mod env;
pub mod expert;
pub mod migrate;
pub mod paths;
pub mod replays;

pub use atomic::{read_json, write_bytes_atomic, write_json_atomic, StorageError};
pub use backup::{create_saves_backup, DEFAULT_RETENTION};
pub use bundles::{CommandLocalizations, LocalizationBundles};
pub use configs::{
    AuthConfig, AutomaticPingConfig, BotConfig, Interval, IntervalUnit, NameStyleConfig,
    PlayersColorEntry, PlayersColorFile, PlayersColorId, ServerConfig,
};
pub use env::load_dotenv;
pub use migrate::{migrate_from_java, resolve_source_res_dir, MigrateOptions, MigrateReport};
pub use paths::DataPaths;
pub use replays::{
    apply_replay_frame_deltas, begin_active_replay, diff_claims, finalize_active_replay,
    list_replays, load_replay, load_training_replays, prune_expired_replays, reconstruct_game_at,
    record_active_replay_frame, record_active_replay_frame_with_attempts,
    rounds_allowed_for_training, save_replay, ClaimDelta, MatchReplay, ReplayFrame, ReplaySummary,
    REPLAY_TTL_SECONDS,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = dir
            .ancestors()
            .nth(2)
            .expect("crates/risk-storage must be under workspace root.");
        root.to_path_buf()
    }

    #[test]
    fn parses_players_color_file_with_16_colors() {
        let path = repo_root().join("res/colors/players.json");
        let file: PlayersColorFile = read_json(&path).expect("read players.json");
        assert_eq!(file.color_set.len(), 16);
        assert_eq!(file.color_set[0].name, "Salmon");
        assert_eq!(file.color_set[15].name, "Cobalt");
        let palette = file.to_legacy_palette("Default-16");
        assert_eq!(palette.sorted_color_set.len(), 16);
    }

    #[test]
    fn interval_parsing_and_clamping() {
        assert_eq!(Interval::parse("30m").unwrap().as_minutes(), 30);
        assert_eq!(Interval::parse("4h").unwrap().as_minutes(), 240);
        assert_eq!(Interval::parse("7d").unwrap().as_minutes(), 10080);
        assert_eq!(
            Interval::parse("10m")
                .unwrap()
                .clamp_to_ping_bounds()
                .as_minutes(),
            30
        );
        assert_eq!(
            Interval::parse("30d")
                .unwrap()
                .clamp_to_ping_bounds()
                .as_minutes(),
            10080
        );
        assert!(Interval::parse("0h").is_none());
    }

    #[test]
    fn auth_aliases_and_dedup() {
        let raw = r#"{"bot_token":" abc ","ownerId":"123"}"#;
        let auth: AuthConfig = serde_json::from_str(raw).unwrap();
        let auth = auth.normalized().unwrap();
        assert_eq!(auth.token, "abc");
        assert_eq!(auth.owner_ids, vec!["123"]);
    }

    #[test]
    fn loads_repo_localization_bundles() {
        let bundles = LocalizationBundles::load_from_dir(&repo_root().join("res/lang/command"));
        assert!(bundles.locale_count() >= 3);
        assert_eq!(bundles.get("en-US", "create.name"), Some("create"));
        assert!(bundles.get("es-ES", "create.description").is_some());
        assert!(bundles.get("tr", "ping.description").is_some());
        assert_eq!(bundles.get("id", "create.name"), Some("buat"));
        assert_eq!(bundles.get("id", "end.name"), Some("akhiri"));
        assert!(bundles.get("id", "ping.description").is_some());
        for locale in bundles.locales() {
            assert!(
                ["en-US", "es-ES", "tr", "id"].contains(&locale),
                "unsupported discord locale: {locale}"
            );
        }
    }

    #[test]
    fn backup_skips_tmp_files_and_writes_zip() {
        let tmp = std::env::temp_dir().join(format!("heydan-backup-test-{}", uuid::Uuid::new_v4()));
        let saves = tmp.join("saves/g1");
        let backups = tmp.join("backups");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("game1.json"), b"{}").unwrap();
        std::fs::write(saves.join(".riskrieg-partial.tmp"), b"bad").unwrap();

        let created = create_saves_backup(&tmp.join("saves"), &backups, 2)
            .expect("backup")
            .expect("zip path");
        assert!(created.is_file());
        let file = std::fs::File::open(&created).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 1);
        assert_eq!(
            archive.by_index(0).unwrap().name().unwrap().as_ref(),
            "g1/game1.json"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loads_dotenv_without_overriding_existing_vars() {
        let tmp = std::env::temp_dir().join(format!("heydan-dotenv-{}", uuid::Uuid::new_v4()));
        std::fs::write(
            &tmp,
            "# comment\nHEYDAN_TEST_A=\"hello\"\nHEYDAN_TEST_B=world\nexport HEYDAN_TEST_C='123'\n",
        )
        .unwrap();
        std::env::set_var("HEYDAN_TEST_B", "preset");
        let count = load_dotenv(&tmp);
        assert!(count >= 2);
        assert_eq!(std::env::var("HEYDAN_TEST_A").unwrap(), "hello");
        assert_eq!(std::env::var("HEYDAN_TEST_B").unwrap(), "preset");
        assert_eq!(std::env::var("HEYDAN_TEST_C").unwrap(), "123");
        std::env::remove_var("HEYDAN_TEST_A");
        std::env::remove_var("HEYDAN_TEST_B");
        std::env::remove_var("HEYDAN_TEST_C");
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn migrate_from_java_dry_run_copy_and_write_env() {
        let base = std::env::temp_dir().join(format!("heydan-migrate-{}", uuid::Uuid::new_v4()));
        let src = base.join("java");
        let dst = base.join("rust");

        std::fs::create_dir_all(src.join("res/auth")).unwrap();
        std::fs::create_dir_all(src.join("res/saves/100")).unwrap();
        std::fs::create_dir_all(src.join("res/config/bot")).unwrap();
        std::fs::create_dir_all(src.join("res/config/server")).unwrap();
        std::fs::write(
            src.join("res/auth/auth.json"),
            r#"{"token":"test-token-123","ownerIds":["42","99"],"clientId":"777"}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("res/config/bot/config.json"),
            r#"{"registerCommandsOnStartup":false}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("res/config/server/config-100.json"),
            r#"{"guildId":100,"mentionOnTurn":true}"#,
        )
        .unwrap();
        std::fs::write(src.join("res/saves/100/.riskrieg-stale.tmp"), b"ignore me").unwrap();

        let fixture = repo_root().join("tests/fixtures/conquest.json");
        std::fs::copy(&fixture, src.join("res/saves/100/200.json")).unwrap();

        // Dry run validates without creating destination files.
        let dry = migrate_from_java(
            &src,
            &dst,
            &MigrateOptions {
                dry_run: true,
                write_env: true,
                ..Default::default()
            },
        )
        .expect("dry run");
        assert!(dry.wrote_env);
        assert_eq!(dry.validated_saves, 1);
        assert!(dry.warnings.is_empty());
        assert!(!dst.join(".env").exists());
        assert!(!dst.join("res/saves/100/200.json").exists());

        // Real migration copies data and skips .riskrieg-*.tmp.
        let live = migrate_from_java(
            &src,
            &dst,
            &MigrateOptions {
                write_env: true,
                ..Default::default()
            },
        )
        .expect("live migrate");
        assert!(live.wrote_env);
        assert_eq!(live.validated_saves, 1);
        assert!(dst.join(".env").is_file());
        assert!(dst.join("res/saves/100/200.json").is_file());
        assert!(!dst.join("res/saves/100/.riskrieg-stale.tmp").exists());
        let env_text = std::fs::read_to_string(dst.join(".env")).unwrap();
        assert!(env_text.contains("DISCORD_TOKEN=test-token-123"));
        assert!(env_text.contains("DISCORD_OWNER_IDS=42,99"));
        assert!(env_text.contains("DISCORD_CLIENT_ID=777"));

        // Re-running without --overwrite skips existing files.
        let rerun = migrate_from_java(
            &src,
            &dst,
            &MigrateOptions {
                write_env: true,
                ..Default::default()
            },
        )
        .expect("rerun migrate");
        assert_eq!(rerun.copied, 0);
        assert!(rerun.skipped_existing >= 4);

        // Same location short-circuits cleanly.
        let same = migrate_from_java(&src, &src, &MigrateOptions::default()).unwrap();
        assert!(same.same_location);

        // Non-existent source fails cleanly.
        assert!(
            migrate_from_java(&base.join("missing"), &dst, &MigrateOptions::default()).is_err()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn server_config_training_opt_out_defaults_on_and_roundtrips() {
        let legacy: ServerConfig =
            serde_json::from_str(r#"{"guildId":100,"mentionOnTurn":true}"#).unwrap();
        assert!(legacy.allow_training_data);
        assert!(legacy.mention_on_turn);

        let opted_out: ServerConfig =
            serde_json::from_str(r#"{"guildId":100,"allowTrainingData":false}"#).unwrap();
        assert!(!opted_out.allow_training_data);

        let base = std::env::temp_dir().join(format!(
            "hyd_training_optout_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = DataPaths::new(&base);
        let cfg_path = paths.server_config_file(100);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        assert!(ServerConfig::training_allowed_for(&paths, "100"));
        write_json_atomic(&cfg_path, &opted_out).unwrap();
        assert!(!ServerConfig::training_allowed_for(&paths, "100"));
        assert!(!rounds_allowed_for_training(&paths, "100"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn replays_round_trip_reconstruct_and_prune() {
        let base = std::env::temp_dir().join(format!(
            "hyd_replay_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = DataPaths::new(&base);
        let fixture = repo_root().join("tests/fixtures/conquest.json");
        let raw = std::fs::read_to_string(&fixture).unwrap();
        let save: risk_core::LegacySave = serde_json::from_str(&raw).unwrap();
        let before = risk_core::Game::from_legacy_save(save).unwrap();
        let mut after = before.clone();
        let nation_id = after.nations[0].identifier.id.clone();
        after.claims.push(risk_core::LegacyClaim {
            identifier: risk_core::StringId::new(nation_id),
            territory: risk_core::LegacyClaimedTerritory {
                identity: risk_core::LegacyTerritoryIdentity {
                    raw_value: "9Z".to_owned(),
                },
                territory_type: risk_core::TerritoryType::Plain,
            },
        });

        record_active_replay_frame(
            &paths,
            "1",
            "c1",
            "Europe",
            &before,
            &after,
            "p1",
            "Alice",
            "Claimed 9Z",
        );
        let rid = finalize_active_replay(&paths, "1", "c1", Some("Alice".to_owned())).unwrap();
        let loaded = load_replay(&paths, "1", &rid).unwrap();
        assert_eq!(loaded.frames.len(), 1);
        assert!(loaded.allow_training_data);
        assert!(loaded.allows_training(&paths));
        assert_eq!(load_training_replays(&paths).len(), 1);

        let opted_out = ServerConfig {
            allow_training_data: false,
            ..ServerConfig::default_for(1)
        };
        let cfg_path = paths.server_config_file(1);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        write_json_atomic(&cfg_path, &opted_out).unwrap();
        assert!(!loaded.allows_training(&paths));
        assert!(!rounds_allowed_for_training(&paths, "1"));
        assert!(load_training_replays(&paths).is_empty());

        let g0 = reconstruct_game_at(&loaded, 0).unwrap();
        assert_eq!(g0.claims.len(), before.claims.len());
        let g1 = reconstruct_game_at(&loaded, 1).unwrap();
        assert_eq!(g1.claims.len(), after.claims.len());
        assert!(g1.claim_by_territory("9Z").is_some());

        let listed = list_replays(&paths, "1", 10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].winner_name.as_deref(), Some("Alice"));

        // Future timestamp past TTL prunes the replay.
        let future = loaded.ended_at + REPLAY_TTL_SECONDS + 10;
        let analysis_path = paths.replay_file("1", &rid).with_extension("analysis");
        std::fs::write(&analysis_path, b"cached").unwrap();
        assert_eq!(prune_expired_replays(&paths, future), 1);
        assert!(!analysis_path.exists());
        assert!(list_replays(&paths, "1", 10).is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }
}
