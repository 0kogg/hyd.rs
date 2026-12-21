use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Legacy Jackson save format DTO matching `com.riskrieg.core.api.game.Save`.
///
/// Kept separate from internal domain types so Java <-> Rust round-trips
/// preserve field names, IDs, timestamps, and unknown fields safely.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacySave {
    pub identifier: StringId,
    pub constants: GameConstants,
    pub palette: LegacyPalette,
    pub creation_time: LegacyInstant,
    pub updated_time: LegacyInstant,
    pub phase: GamePhase,
    pub map_codename: String,
    pub players: Vec<LegacyPlayer>,
    pub nations: Vec<LegacyNation>,
    pub claims: Vec<LegacyClaim>,
    #[serde(default)]
    pub alliances: Vec<LegacyAlliance>,
    #[serde(default)]
    pub feature_flags: Vec<LegacyFeatureFlag>,
    #[serde(rename = "type")]
    pub mode_type: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct StringId {
    pub id: String,
}

impl StringId {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameConstants {
    pub minimum_players: u32,
    pub maximum_players: u32,
    pub initial_claim_amount: u32,
    pub claim_increase_threshold: u32,
    pub capital_attack_bonus: u32,
    pub capital_defense_bonus: u32,
}

impl Default for GameConstants {
    fn default() -> Self {
        Self {
            minimum_players: 2,
            maximum_players: 16,
            initial_claim_amount: 1,
            claim_increase_threshold: 5,
            capital_attack_bonus: 2,
            capital_defense_bonus: 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPalette {
    pub name: String,
    pub text_color: LegacyColor,
    pub border_color: LegacyColor,
    pub territory_color: LegacyColor,
    pub land_color: LegacyColor,
    pub water_color: LegacyColor,
    pub connection_color: LegacyColor,
    pub sorted_color_set: Vec<LegacyColor>,
}

impl LegacyPalette {
    pub fn color_by_id(&self, color_id: i32) -> Option<&LegacyColor> {
        self.sorted_color_set
            .iter()
            .find(|c| c.order == color_id)
            .or_else(|| self.sorted_color_set.last())
    }

    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.name.hash(&mut hasher);
        for color in [
            &self.text_color,
            &self.border_color,
            &self.territory_color,
            &self.land_color,
            &self.water_color,
            &self.connection_color,
        ] {
            color.hash(&mut hasher);
        }
        self.sorted_color_set.hash(&mut hasher);
        hasher.finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyColor {
    pub order: i32,
    pub name: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl LegacyColor {
    pub fn argb(&self) -> u32 {
        0xFF00_0000 | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn rgba(&self) -> [u8; 4] {
        [self.r, self.g, self.b, 0xFF]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct LegacyInstant {
    pub seconds: i64,
    pub nanos: u32,
}

impl LegacyInstant {
    pub fn now() -> Self {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(dur) => Self {
                seconds: dur.as_secs() as i64,
                nanos: dur.subsec_nanos(),
            },
            Err(_) => Self {
                seconds: 0,
                nanos: 0,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GamePhase {
    Setup,
    Active,
    Ended,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyPlayer {
    pub identifier: StringId,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyNation {
    pub identifier: StringId,
    pub color_id: i32,
    pub leader_identifier: StringId,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyClaim {
    pub identifier: StringId,
    pub territory: LegacyClaimedTerritory,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyClaimedTerritory {
    pub identity: LegacyTerritoryIdentity,
    #[serde(rename = "type")]
    pub territory_type: TerritoryType,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyTerritoryIdentity {
    pub raw_value: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TerritoryType {
    Plain,
    Capital,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyAlliance {
    pub ally: StringId,
    pub coally: StringId,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LegacyFeatureFlag {
    pub feature: Feature,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Feature {
    Alliances,
    Campaign,
    Analysis,
    #[serde(other)]
    Unknown,
}

pub const MODE_TYPE_CONQUEST: &str = "com.riskrieg.core.api.game.mode.Conquest";
pub const MODE_TYPE_REGICIDE: &str = "com.riskrieg.core.api.game.mode.Regicide";
pub const MODE_TYPE_BRAWL: &str = "com.riskrieg.core.api.game.mode.Brawl";
pub const MODE_TYPE_BLITZKRIEG: &str = "blitzkrieg";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum GameMode {
    Conquest,
    Regicide,
    Brawl,
    Blitzkrieg,
}

impl GameMode {
    pub fn from_type_name(s: &str) -> Option<Self> {
        match s {
            MODE_TYPE_CONQUEST | "Conquest" | "CONQUEST" | "conquest" => Some(Self::Conquest),
            MODE_TYPE_REGICIDE | "Regicide" | "REGICIDE" | "regicide" => Some(Self::Regicide),
            MODE_TYPE_BRAWL | "Brawl" | "BRAWL" | "brawl" => Some(Self::Brawl),
            MODE_TYPE_BLITZKRIEG | "Blitzkrieg" | "BLITZKRIEG" => Some(Self::Blitzkrieg),
            _ => None,
        }
    }

    pub fn type_name(self) -> &'static str {
        match self {
            Self::Conquest => MODE_TYPE_CONQUEST,
            Self::Regicide => MODE_TYPE_REGICIDE,
            Self::Brawl => MODE_TYPE_BRAWL,
            Self::Blitzkrieg => MODE_TYPE_BLITZKRIEG,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Conquest => "Conquest",
            Self::Regicide => "Regicide",
            Self::Brawl => "Brawl",
            Self::Blitzkrieg => "Blitzkrieg",
        }
    }
}
