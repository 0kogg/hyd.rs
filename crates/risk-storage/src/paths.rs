use std::path::{Path, PathBuf};

/// Mirrors `com.riskrieg.bot.BotConstants` runtime path resolution.
///
/// Honors `RISKRIEG_HOME` env var; defaults to current directory (`.`).
#[derive(Clone, Debug)]
pub struct DataPaths {
    root: PathBuf,
}

impl DataPaths {
    /// Resolves data root from `RISKRIEG_HOME`, falling back to `.` if `./res` exists,
    /// or `..` if `../res` exists (so running from `heydan-rs/` works out of the box).
    pub fn from_env() -> Self {
        if let Ok(val) = std::env::var("RISKRIEG_HOME") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Self::new(trimmed.replace('\\', "/"));
            }
        }
        if Path::new("res").is_dir() {
            Self::new(".")
        } else if Path::new("../res").is_dir() {
            Self::new("..")
        } else {
            Self::new(".")
        }
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn auth_file(&self) -> PathBuf {
        self.root.join("res/auth/auth.json")
    }

    pub fn bot_config_file(&self) -> PathBuf {
        self.root.join("res/config/bot/config.json")
    }

    pub fn name_style_file(&self) -> PathBuf {
        self.root.join("res/config/bot/name-style.json")
    }

    /// Checked-in Riskgine weights-only artifact (the only training output intended to leave a host).
    pub fn riskgine_weights_file(&self) -> PathBuf {
        self.root.join("res/config/riskgine/weights.json")
    }

    /// Local marker recording the last Monday auto-train attempt date (YYYY-MM-DD).
    pub fn riskgine_auto_train_marker_file(&self) -> PathBuf {
        self.root.join("res/config/riskgine/last-auto-train.txt")
    }

    /// Local-only RAC hardware calibration cache (never tracked or uploaded).
    pub fn riskgine_calibration_file(&self) -> PathBuf {
        self.root.join("res/config/riskgine/calibration.json")
    }

    pub fn server_config_file(&self, guild_id: u64) -> PathBuf {
        self.root
            .join(format!("res/config/server/config-{guild_id}.json"))
    }

    pub fn auto_ping_dir(&self) -> PathBuf {
        self.root.join("res/config/service/automatic-ping")
    }

    pub fn auto_ping_file(&self, group_id: &str, game_id: &str) -> PathBuf {
        self.auto_ping_dir()
            .join(group_id)
            .join(format!("{game_id}.json"))
    }

    pub fn saves_dir(&self) -> PathBuf {
        self.root.join("res/saves")
    }

    pub fn save_file(&self, group_id: &str, game_id: &str) -> PathBuf {
        self.saves_dir()
            .join(group_id)
            .join(format!("{game_id}.json"))
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("res/backups")
    }

    pub fn maps_dir(&self) -> PathBuf {
        self.root.join("res/maps")
    }

    pub fn map_file(&self, codename: &str) -> PathBuf {
        self.maps_dir().join(format!("{codename}.rkm"))
    }

    pub fn rsm_map_file(&self, codename: &str) -> PathBuf {
        self.maps_dir().join(format!("{codename}.rsm"))
    }

    /// Prefers `<codename>.rsm` (Rusky Map) when present, falling back to `<codename>.rkm`.
    pub fn find_map_file(&self, codename: &str) -> PathBuf {
        let rsm = self.rsm_map_file(codename);
        if rsm.is_file() {
            rsm
        } else {
            self.map_file(codename)
        }
    }

    pub fn map_metadata_dir(&self) -> PathBuf {
        self.root.join("res/maps/metadata")
    }

    pub fn map_metadata_file(&self, codename: &str) -> PathBuf {
        self.map_metadata_dir().join(format!("{codename}.json"))
    }

    pub fn fonts_dir(&self) -> PathBuf {
        self.root.join("res/font")
    }

    pub fn images_dir(&self) -> PathBuf {
        self.root.join("res/images")
    }

    pub fn capital_mask_file(&self) -> PathBuf {
        self.images_dir().join("capital-mask.png")
    }

    pub fn skull_image_file(&self) -> PathBuf {
        self.images_dir().join("skull.png")
    }

    pub fn players_colors_file(&self) -> PathBuf {
        self.root.join("res/colors/players.json")
    }

    pub fn lang_command_dir(&self) -> PathBuf {
        self.root.join("res/lang/command")
    }

    pub fn replays_dir(&self) -> PathBuf {
        self.root.join("res/replays")
    }

    pub fn guild_replays_dir(&self, guild_id: &str) -> PathBuf {
        self.replays_dir().join(guild_id)
    }

    pub fn replay_file(&self, guild_id: &str, replay_id: &str) -> PathBuf {
        self.guild_replays_dir(guild_id)
            .join(format!("{replay_id}.json"))
    }

    pub fn active_replay_file(&self, guild_id: &str, channel_id: &str) -> PathBuf {
        self.guild_replays_dir(guild_id)
            .join(format!("active-{channel_id}.json"))
    }
}
