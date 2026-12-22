use std::collections::BTreeMap;

use risk_core::{
    Game, GamePhase, LegacyClaim, LegacyClaimedTerritory, LegacyInstant, LegacySave,
    LegacyTerritoryIdentity, StringId, TerritoryType,
};
use serde::{Deserialize, Serialize};

use crate::atomic::{read_json, write_json_atomic, StorageError};
use crate::configs::ServerConfig;
use crate::paths::DataPaths;

fn default_training_allowed() -> bool {
    true
}

/// Finished match replays are retained for 7 days.
pub const REPLAY_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;

/// Compact per-territory ownership change between consecutive turns.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClaimDelta {
    pub t: String,
    /// `None` means the territory became neutral/unclaimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub o: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub c: bool,
}

/// Single recorded action/turn inside a `MatchReplay`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplayFrame {
    pub turn: u32,
    pub actor_id: String,
    pub actor_name: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<ClaimDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_tag: Option<String>,
    /// Exact attempted target IDs for `/claim` turns (enables luck vs skill separation in replays).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempted_targets: Option<Vec<String>>,
    /// Nation controlled by the actor when recorded. Absent in older replay files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_nation_id: Option<String>,
}

/// Compact action-delta match replay stored under `res/replays/<guild_id>/<id>.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MatchReplay {
    pub id: String,
    pub guild_id: String,
    pub channel_id: String,
    pub map_codename: String,
    pub map_display_name: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_name: Option<String>,
    pub started_at: i64,
    pub ended_at: i64,
    /// Snapshot of the server's training opt-out setting at finalization time.
    #[serde(default = "default_training_allowed")]
    pub allow_training_data: bool,
    pub initial_state: LegacySave,
    #[serde(default)]
    pub frames: Vec<ReplayFrame>,
}

impl MatchReplay {
    /// True only if the replay was recorded while training was allowed AND the
    /// server's current config still allows its rounds to be used for training.
    pub fn allows_training(&self, paths: &DataPaths) -> bool {
        self.allow_training_data && ServerConfig::training_allowed_for(paths, &self.guild_id)
    }
}

/// Whether finished rounds in `guild_id` may be used to train Riskgine.
pub fn rounds_allowed_for_training(paths: &DataPaths, guild_id: &str) -> bool {
    ServerConfig::training_allowed_for(paths, guild_id)
}

/// Lightweight metadata entry for `/replays` listing without loading full claim diffs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplaySummary {
    pub id: String,
    pub map_display_name: String,
    pub mode: String,
    pub winner_name: Option<String>,
    pub turns: usize,
    pub ended_at: i64,
}

/// Computes compact claim deltas going from `before` to `after`.
pub fn diff_claims(before: &[LegacyClaim], after: &[LegacyClaim]) -> Vec<ClaimDelta> {
    let mut prev: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for c in before {
        prev.insert(
            c.territory.identity.raw_value.as_str(),
            (
                c.identifier.id.as_str(),
                c.territory.territory_type == TerritoryType::Capital,
            ),
        );
    }
    let mut next: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for c in after {
        next.insert(
            c.territory.identity.raw_value.as_str(),
            (
                c.identifier.id.as_str(),
                c.territory.territory_type == TerritoryType::Capital,
            ),
        );
    }

    let mut deltas = Vec::new();
    for (&tid, &(owner, is_cap)) in &next {
        if prev.get(tid) != Some(&(owner, is_cap)) {
            deltas.push(ClaimDelta {
                t: tid.to_owned(),
                o: Some(owner.to_owned()),
                c: is_cap,
            });
        }
    }
    for &tid in prev.keys() {
        if !next.contains_key(tid) {
            deltas.push(ClaimDelta {
                t: tid.to_owned(),
                o: None,
                c: false,
            });
        }
    }
    deltas
}

/// Applies a single `ReplayFrame`'s claim deltas in place so callers can step through
/// replays in O(frames) instead of calling `reconstruct_game_at` repeatedly (O(frames^2)).
pub fn apply_replay_frame_deltas(game: &mut Game, frame: &ReplayFrame) {
    for d in &frame.deltas {
        game.claims
            .retain(|c| c.territory.identity.raw_value != d.t);
        if let Some(ref owner) = d.o {
            game.claims.push(LegacyClaim {
                identifier: StringId::new(owner.as_str()),
                territory: LegacyClaimedTerritory {
                    identity: LegacyTerritoryIdentity {
                        raw_value: d.t.clone(),
                    },
                    territory_type: if d.c {
                        TerritoryType::Capital
                    } else {
                        TerritoryType::Plain
                    },
                },
            });
        }
    }
}

/// Reconstructs the `Game` state after applying `frames[0..=frame_index]`.
/// Passing `frame_index = 0` returns the initial starting board before any frame deltas,
/// and `frame_index = frames.len()` returns the final board.
pub fn reconstruct_game_at(replay: &MatchReplay, frame_index: usize) -> Result<Game, String> {
    let mut game = Game::from_legacy_save(replay.initial_state.clone())
        .map_err(|e| format!("Failed to load replay base state: {e}"))?;
    let limit = frame_index.min(replay.frames.len());
    for frame in &replay.frames[..limit] {
        apply_replay_frame_deltas(&mut game, frame);
    }
    Ok(game)
}

/// Initializes the channel's active replay from the post-setup game state at `/start`.
/// Setup capital-placement frames are intentionally not stored; this snapshot becomes frame 0.
pub fn begin_active_replay(
    paths: &DataPaths,
    guild_id: &str,
    channel_id: &str,
    map_display_name: &str,
    game: &Game,
) -> Result<(), StorageError> {
    let path = paths.active_replay_file(guild_id, channel_id);
    let now = LegacyInstant::now().seconds;
    let replay = MatchReplay {
        id: format!("active-{channel_id}"),
        guild_id: guild_id.to_owned(),
        channel_id: channel_id.to_owned(),
        map_codename: game.map_codename.clone(),
        map_display_name: map_display_name.to_owned(),
        mode: game.mode.display_name().to_owned(),
        winner_name: None,
        started_at: now,
        ended_at: 0,
        allow_training_data: ServerConfig::training_allowed_for(paths, guild_id),
        initial_state: game.to_legacy_save(),
        frames: Vec::new(),
    };
    write_json_atomic(&path, &replay)
}

/// Appends a single turn delta to the channel's active sidecar replay file.
#[allow(clippy::too_many_arguments)]
pub fn record_active_replay_frame(
    paths: &DataPaths,
    guild_id: &str,
    channel_id: &str,
    map_display_name: &str,
    before: &Game,
    after: &Game,
    actor_id: &str,
    actor_name: &str,
    summary: &str,
) {
    record_active_replay_frame_with_attempts(
        paths,
        guild_id,
        channel_id,
        map_display_name,
        before,
        after,
        actor_id,
        actor_name,
        summary,
        None,
    );
}

/// Appends a turn delta along with optional exact attempted target IDs for skill-vs-luck replay analysis.
#[allow(clippy::too_many_arguments)]
pub fn record_active_replay_frame_with_attempts(
    paths: &DataPaths,
    guild_id: &str,
    channel_id: &str,
    map_display_name: &str,
    before: &Game,
    after: &Game,
    actor_id: &str,
    actor_name: &str,
    summary: &str,
    attempted_targets: Option<Vec<String>>,
) {
    // Replays begin at `/start`; never record setup capital placement or other setup actions.
    if before.phase == GamePhase::Setup {
        return;
    }
    let actor_nation_id = before
        .nation_by_leader(actor_id)
        .map(|nation| nation.identifier.id.clone());
    let path = paths.active_replay_file(guild_id, channel_id);
    let mut replay = read_json::<MatchReplay>(&path)
        .ok()
        .filter(|r| r.initial_state.creation_time == before.creation_time)
        .unwrap_or_else(|| {
            let now = LegacyInstant::now().seconds;
            MatchReplay {
                id: format!("active-{channel_id}"),
                guild_id: guild_id.to_owned(),
                channel_id: channel_id.to_owned(),
                map_codename: before.map_codename.clone(),
                map_display_name: map_display_name.to_owned(),
                mode: before.mode.display_name().to_owned(),
                winner_name: None,
                started_at: now,
                ended_at: 0,
                allow_training_data: ServerConfig::training_allowed_for(paths, guild_id),
                initial_state: before.to_legacy_save(),
                frames: Vec::new(),
            }
        });
    replay.allow_training_data = ServerConfig::training_allowed_for(paths, guild_id);
    let deltas = diff_claims(&before.claims, &after.claims);
    let turn = (replay.frames.len() + 1) as u32;
    replay.frames.push(ReplayFrame {
        turn,
        actor_id: actor_id.to_owned(),
        actor_name: actor_name.to_owned(),
        summary: summary.trim().to_owned(),
        deltas,
        eval_tag: None,
        attempted_targets,
        actor_nation_id,
    });
    let _ = write_json_atomic(&path, &replay);
}

/// Finalizes the channel's active replay into a 7-day persisted replay file and returns its ID.
pub fn finalize_active_replay(
    paths: &DataPaths,
    guild_id: &str,
    channel_id: &str,
    winner_name: Option<String>,
) -> Option<String> {
    let active_path = paths.active_replay_file(guild_id, channel_id);
    let mut replay = read_json::<MatchReplay>(&active_path).ok()?;
    let now = LegacyInstant::now().seconds;
    let id = format!("{now}-{channel_id}");
    replay.id = id.clone();
    replay.ended_at = now;
    replay.winner_name = winner_name;
    replay.allow_training_data = ServerConfig::training_allowed_for(paths, guild_id);
    let final_path = paths.replay_file(guild_id, &id);
    if write_json_atomic(&final_path, &replay).is_ok() {
        let _ = std::fs::remove_file(&active_path);
        Some(id)
    } else {
        None
    }
}

pub fn load_replay(
    paths: &DataPaths,
    guild_id: &str,
    replay_id: &str,
) -> Result<MatchReplay, StorageError> {
    read_json(&paths.replay_file(guild_id, replay_id))
}

pub fn save_replay(paths: &DataPaths, replay: &MatchReplay) -> Result<(), StorageError> {
    write_json_atomic(&paths.replay_file(&replay.guild_id, &replay.id), replay)
}

/// Lists finished replays for `guild_id`, newest first (up to `limit`).
pub fn list_replays(paths: &DataPaths, guild_id: &str, limit: usize) -> Vec<ReplaySummary> {
    let dir = paths.guild_replays_dir(guild_id);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem.starts_with("active-") {
            continue;
        }
        let Ok(replay) = read_json::<MatchReplay>(&path) else {
            continue;
        };
        out.push(ReplaySummary {
            id: replay.id,
            map_display_name: replay.map_display_name,
            mode: replay.mode,
            winner_name: replay.winner_name,
            turns: replay.frames.len(),
            ended_at: replay.ended_at,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.ended_at));
    out.truncate(limit);
    out
}

/// Loads every completed replay whose server currently permits Riskgine training use.
pub fn load_training_replays(paths: &DataPaths) -> Vec<MatchReplay> {
    let root = paths.replays_dir();
    let Ok(groups) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for group in groups.flatten() {
        let group_path = group.path();
        if !group_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&group_path) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if stem.starts_with("active-") {
                continue;
            }
            if let Ok(replay) = read_json::<MatchReplay>(&path) {
                if replay.allows_training(paths) {
                    out.push(replay);
                }
            }
        }
    }
    out.sort_by_key(|r| r.ended_at);
    out
}

/// Deletes finished replays older than `REPLAY_TTL_SECONDS`.
pub fn prune_expired_replays(paths: &DataPaths, now_seconds: i64) -> usize {
    let root = paths.replays_dir();
    let Ok(groups) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0usize;
    for group in groups.flatten() {
        let group_path = group.path();
        if !group_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(group_path) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if stem.starts_with("active-") {
                continue;
            }
            if let Ok(replay) = read_json::<MatchReplay>(&path) {
                if now_seconds.saturating_sub(replay.ended_at) > REPLAY_TTL_SECONDS
                    && std::fs::remove_file(&path).is_ok()
                {
                    let _ = std::fs::remove_file(path.with_extension("analysis"));
                    removed += 1;
                }
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{
        GameConstants, GameMode, LegacyClaimedTerritory, LegacyTerritoryIdentity, StringId,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_paths(tag: &str) -> DataPaths {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        DataPaths::new(std::env::temp_dir().join(format!("heydan-{tag}-{nanos}")))
    }

    fn claim(owner: &str, tid: &str, territory_type: TerritoryType) -> LegacyClaim {
        LegacyClaim {
            identifier: StringId::new(owner),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type,
            },
        }
    }

    #[test]
    fn legacy_replay_frame_json_defaults_new_fields() {
        let frame: ReplayFrame = serde_json::from_str(
            r#"{"turn":1,"actor_id":"p1","actor_name":"Alice","summary":"**Alice** has claimed: `A`"}"#,
        )
        .unwrap();
        assert_eq!(frame.turn, 1);
        assert!(frame.deltas.is_empty());
        assert!(frame.attempted_targets.is_none());
        assert!(frame.actor_nation_id.is_none());
    }

    #[test]
    fn begin_active_replay_snapshots_start_and_records_actor_metadata() {
        let paths = temp_paths("active-replay");
        let palette = risk_core::palette_preset(None);
        let mut game = Game::new(
            "g1",
            GameMode::Conquest,
            GameConstants::default(),
            palette.clone(),
            Vec::new(),
        )
        .unwrap();
        game.map_codename = "test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        let nation = game
            .create_nation(&palette.sorted_color_set[0], "p1")
            .unwrap();
        let nation_id = nation.identifier.id.clone();
        game.phase = GamePhase::Active;
        game.claims
            .push(claim(&nation_id, "A", TerritoryType::Capital));

        // Setup-phase actions are never recorded, even if no active replay exists yet.
        let mut setup_before = game.clone();
        setup_before.phase = GamePhase::Setup;
        setup_before.claims.clear();
        let mut setup_after = setup_before.clone();
        setup_after
            .claims
            .push(claim(&nation_id, "A", TerritoryType::Capital));
        record_active_replay_frame_with_attempts(
            &paths,
            "1",
            "c1",
            "Test Map",
            &setup_before,
            &setup_after,
            "p1",
            "Alice",
            "setup claim",
            Some(Vec::new()),
        );
        let active_path = paths.active_replay_file("1", "c1");
        assert!(read_json::<MatchReplay>(&active_path).is_err());

        begin_active_replay(&paths, "1", "c1", "Test Map", &game).unwrap();
        let started = read_json::<MatchReplay>(&active_path).unwrap();
        assert!(started.frames.is_empty());
        assert_eq!(started.initial_state.claims.len(), 1);
        assert_eq!(started.initial_state.phase, GamePhase::Active);

        let mut after = game.clone();
        after
            .claims
            .push(claim(&nation_id, "B", TerritoryType::Plain));
        record_active_replay_frame_with_attempts(
            &paths,
            "1",
            "c1",
            "Test Map",
            &game,
            &after,
            "p1",
            "Alice",
            "**Alice** has claimed: `B`",
            Some(vec!["B".to_owned()]),
        );
        let active = read_json::<MatchReplay>(&active_path).unwrap();
        assert_eq!(active.frames.len(), 1);
        assert_eq!(
            active.frames[0].actor_nation_id.as_deref(),
            Some(nation_id.as_str())
        );
        assert_eq!(
            active.frames[0].attempted_targets,
            Some(vec!["B".to_owned()])
        );
        assert_eq!(active.frames[0].deltas.len(), 1);
        assert_eq!(active.frames[0].deltas[0].t, "B");

        let _ = std::fs::remove_dir_all(paths.root());
    }
}
