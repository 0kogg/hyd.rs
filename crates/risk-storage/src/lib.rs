pub mod atomic;
pub mod backup;
pub mod bundles;
pub mod configs;
pub mod env;
pub mod paths;

pub use atomic::{read_json, write_bytes_atomic, write_json_atomic, StorageError};
pub use backup::{create_saves_backup, DEFAULT_RETENTION};
pub use bundles::LocalizationBundles;
pub use configs::{
    AuthConfig, AutomaticPingConfig, BotConfig, Interval, IntervalUnit, NameStyleConfig,
    PlayersColorEntry, PlayersColorFile, PlayersColorId, ServerConfig,
};
pub use env::load_dotenv;
pub use paths::DataPaths;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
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
        assert_eq!(archive.by_index(0).unwrap().name(), "g1/game1.json");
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
}
