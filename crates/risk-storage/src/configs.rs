use std::collections::HashSet;

use risk_core::{LegacyInstant, StringId};
use serde::{Deserialize, Serialize};

use crate::atomic::{read_json, StorageError};
use crate::paths::DataPaths;

/// Exact Rust equivalent of `com.riskrieg.bot.auth.DefaultAuth`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfig {
    #[serde(alias = "botToken", alias = "bot_token")]
    pub token: String,
    #[serde(
        default,
        alias = "client_id",
        alias = "clientID",
        alias = "applicationId",
        alias = "application_id"
    )]
    pub client_id: String,
    #[serde(
        default,
        alias = "ownerId",
        alias = "ownerID",
        alias = "owner_ids",
        alias = "owner",
        alias = "owners",
        deserialize_with = "string_or_vec"
    )]
    pub owner_ids: Vec<String>,
}

impl AuthConfig {
    /// Loads auth from `DISCORD_TOKEN` env var (plus optional `DISCORD_OWNER_IDS`) if set,
    /// otherwise falls back to `res/auth/auth.json`.
    pub fn from_env_or_file(auth_path: &std::path::Path) -> Result<Self, StorageError> {
        if let Ok(token) = std::env::var("DISCORD_TOKEN") {
            let trimmed = token.trim().to_owned();
            if !trimmed.is_empty() {
                let owner_ids = std::env::var("DISCORD_OWNER_IDS")
                    .unwrap_or_default()
                    .split([',', ' ', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let client_id = std::env::var("DISCORD_CLIENT_ID")
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                return Self {
                    token: trimmed,
                    client_id,
                    owner_ids,
                }
                .normalized();
            }
        }
        let raw: Self = crate::atomic::read_json(auth_path)?;
        raw.normalized()
    }

    pub fn normalized(mut self) -> Result<Self, StorageError> {
        self.token = self.token.trim().to_owned();
        if self.token.is_empty() {
            return Err(StorageError::InvalidConfig(
                "auth.json token must not be blank".to_owned(),
            ));
        }
        self.client_id = self.client_id.trim().to_owned();
        let mut seen = HashSet::new();
        self.owner_ids = self
            .owner_ids
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && seen.insert(s.clone()))
            .collect();
        Ok(self)
    }
}

fn string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
        Null,
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
        OneOrMany::Null => Vec::new(),
    })
}

/// Exact Rust equivalent of `com.riskrieg.bot.config.BotConfig`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConfig {
    #[serde(default = "default_true")]
    pub register_commands_on_startup: bool,
    #[serde(default)]
    pub upstream_invite: String,
}

fn default_true() -> bool {
    true
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            register_commands_on_startup: true,
            upstream_invite: String::new(),
        }
    }
}

/// Exact Rust equivalent of `com.riskrieg.bot.config.ServerConfig`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub guild_id: u64,
    #[serde(default)]
    pub kick_on_server_exit: bool,
    #[serde(default = "default_true")]
    pub mention_on_turn: bool,
    /// Whether finished rounds in this server may be used to train Riskgine.
    /// Opt-out: defaults to `true` for legacy configs that predate the setting.
    #[serde(default = "default_true")]
    pub allow_training_data: bool,
    #[serde(default)]
    pub upstream_invite: String,
}

impl ServerConfig {
    pub fn default_for(guild_id: u64) -> Self {
        Self {
            guild_id,
            kick_on_server_exit: false,
            mention_on_turn: true,
            allow_training_data: true,
            upstream_invite: String::new(),
        }
    }

    /// Reads this guild's config and reports whether its rounds may be used for training.
    /// Missing/corrupt configs default to allowed (the setting is an opt-out).
    pub fn training_allowed_for(paths: &DataPaths, guild_id: &str) -> bool {
        let Ok(gid) = guild_id.parse::<u64>() else {
            return true;
        };
        read_json::<Self>(&paths.server_config_file(gid))
            .map(|cfg| cfg.allow_training_data)
            .unwrap_or(true)
    }
}

/// Time unit matching `java.util.concurrent.TimeUnit` strings used in Java JSON configs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IntervalUnit {
    Minutes,
    Hours,
    Days,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub period: u64,
    pub unit: IntervalUnit,
}

impl Interval {
    pub const MIN_MINUTES: u64 = 30;
    pub const MAX_MINUTES: u64 = 7 * 24 * 60;
    pub const DEFAULT: Self = Self {
        period: 4,
        unit: IntervalUnit::Hours,
    };

    pub fn as_minutes(self) -> u64 {
        match self.unit {
            IntervalUnit::Minutes => self.period,
            IntervalUnit::Hours => self.period.saturating_mul(60),
            IntervalUnit::Days => self.period.saturating_mul(24 * 60),
        }
    }

    pub fn clamp_to_ping_bounds(self) -> Self {
        let mins = self.as_minutes();
        if mins < Self::MIN_MINUTES {
            Self {
                period: Self::MIN_MINUTES,
                unit: IntervalUnit::Minutes,
            }
        } else if mins > Self::MAX_MINUTES {
            Self {
                period: 7,
                unit: IntervalUnit::Days,
            }
        } else {
            self
        }
    }

    /// Parses strings like `30m`, `4h`, `7d` (bare numbers default to minutes).
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        let last = trimmed.chars().last()?;
        let (num_str, unit) = if last.is_ascii_alphabetic() {
            let unit = match last {
                'm' => IntervalUnit::Minutes,
                'h' => IntervalUnit::Hours,
                'd' => IntervalUnit::Days,
                _ => return None,
            };
            (&trimmed[..trimmed.len() - 1], unit)
        } else {
            (trimmed.as_str(), IntervalUnit::Minutes)
        };
        let period: u64 = num_str.trim().parse().ok()?;
        if period == 0 {
            return None;
        }
        Some(Self { period, unit })
    }
}

/// Exact Rust equivalent of `com.riskrieg.bot.config.service.AutomaticPingConfig`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomaticPingConfig {
    pub group_id: String,
    pub identifier: StringId,
    pub enabled: bool,
    pub interval: Interval,
    #[serde(default)]
    pub last_ping: Option<LegacyInstant>,
}

/// Exact Rust equivalent of `NameStyleService.Style` (`res/config/bot/name-style.json`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NameStyleConfig {
    pub font: Option<u8>,
    pub effect: Option<u8>,
    pub colors: Option<Vec<u32>>,
}

impl NameStyleConfig {
    pub fn reset() -> Self {
        Self {
            font: None,
            effect: None,
            colors: None,
        }
    }

    pub fn is_reset(&self) -> bool {
        self.font.is_none() && self.effect.is_none() && self.colors.is_none()
    }

    pub fn validate(&self) -> Result<(), StorageError> {
        if self.is_reset() {
            return Ok(());
        }
        let font = self
            .font
            .ok_or_else(|| StorageError::InvalidConfig("font is required".into()))?;
        let effect = self
            .effect
            .ok_or_else(|| StorageError::InvalidConfig("effect is required".into()))?;
        let colors = self
            .colors
            .as_ref()
            .ok_or_else(|| StorageError::InvalidConfig("colors is required".into()))?;
        if !(1..=12).contains(&font) {
            return Err(StorageError::InvalidConfig("font must be 1..=12".into()));
        }
        if !(1..=6).contains(&effect) {
            return Err(StorageError::InvalidConfig("effect must be 1..=6".into()));
        }
        if colors.is_empty() || colors.len() > 2 || colors.iter().any(|&c| c > 0xFF_FFFF) {
            return Err(StorageError::InvalidConfig(
                "colors must contain 1-2 RGB values in 0..=0xFFFFFF".into(),
            ));
        }
        if effect == 2 && colors.len() != 2 {
            return Err(StorageError::InvalidConfig(
                "Gradient effect requires 2 colors".into(),
            ));
        }
        Ok(())
    }
}

/// Structure of `res/colors/players.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayersColorFile {
    pub color_set: Vec<PlayersColorEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlayersColorEntry {
    pub id: PlayersColorId,
    pub name: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlayersColorId {
    pub value: i32,
}

impl PlayersColorFile {
    pub fn to_legacy_palette(&self, name: &str) -> risk_core::LegacyPalette {
        use risk_core::{LegacyColor, LegacyPalette};
        let default_border = LegacyColor {
            order: i32::MIN,
            name: "Border".to_owned(),
            r: 116,
            g: 79,
            b: 40,
        };
        LegacyPalette {
            name: name.to_owned(),
            text_color: LegacyColor {
                order: i32::MIN,
                name: "Text".to_owned(),
                r: 116,
                g: 79,
                b: 40,
            },
            border_color: default_border,
            territory_color: LegacyColor {
                order: i32::MIN,
                name: "Territory".to_owned(),
                r: 224,
                g: 219,
                b: 227,
            },
            land_color: LegacyColor {
                order: i32::MIN,
                name: "Land".to_owned(),
                r: 200,
                g: 183,
                b: 173,
            },
            water_color: LegacyColor {
                order: i32::MIN,
                name: "Water".to_owned(),
                r: 192,
                g: 163,
                b: 146,
            },
            connection_color: LegacyColor {
                order: i32::MIN,
                name: "Connection".to_owned(),
                r: 148,
                g: 125,
                b: 111,
            },
            sorted_color_set: self
                .color_set
                .iter()
                .map(|e| LegacyColor {
                    order: e.id.value,
                    name: e.name.clone(),
                    r: e.r,
                    g: e.g,
                    b: e.b,
                })
                .collect(),
        }
    }
}
