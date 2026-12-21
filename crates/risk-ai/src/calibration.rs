use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use risk_core::{
    palette_preset, Game, GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
    LegacyTerritoryIdentity, StringId, TerritoryType,
};
use risk_map::{AdjacencyTable, Border, RkmMap, Territory};
use risk_storage::{write_json_atomic, DataPaths};
use serde::{Deserialize, Serialize};

use crate::board::FastBoard;
use crate::eval::{evaluate_fast_board_linear, EvalWeights};
use crate::mcts::MctsConfig;
use crate::{EVALUATOR_VERSION, RISKGINE_VERSION};

/// Local-only calibration cache schema.
pub const CALIBRATION_SCHEMA_VERSION: u32 = 1;
/// Reference evaluator throughput used to derive RAC scale factors.
/// Intentionally hardware-agnostic; fast/slow hosts get bounded multiplier adjustments.
pub const REFERENCE_EVALS_PER_SEC: f64 = 250_000.0;
/// Local benchmark duration (the result is cached; nothing is uploaded).
const BENCHMARK_TARGET_MS: u64 = 12;

fn default_calibration_schema() -> u32 {
    CALIBRATION_SCHEMA_VERSION
}

/// Raw local benchmark result. No hardware identifiers, hostnames, or player data exist here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalibrationMeasurement {
    pub elapsed_ms: f32,
    pub iterations: u64,
    pub evals_per_sec: f64,
}

/// Runtime Adaptive Calibration (RAC) profile cached locally per host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationProfile {
    #[serde(default = "default_calibration_schema")]
    pub schema_version: u32,
    pub engine_version: String,
    pub evaluator_version: u32,
    pub measured_at: u64,
    pub benchmark_ms: f32,
    pub iterations: u64,
    pub evals_per_sec: f64,
    pub speed_factor: f32,
    pub iteration_scale: f32,
    pub budget_scale: f32,
    pub tt_entries: u32,
}

impl CalibrationProfile {
    /// Derives a bounded RAC profile from a measured local benchmark.
    pub fn from_measurement(measurement: CalibrationMeasurement, measured_at: u64) -> Self {
        let evals = if measurement.evals_per_sec.is_finite() && measurement.evals_per_sec > 0.0 {
            measurement.evals_per_sec
        } else {
            REFERENCE_EVALS_PER_SEC
        };
        let raw_speed = (evals / REFERENCE_EVALS_PER_SEC) as f32;
        let speed_factor = raw_speed.clamp(0.25, 4.0);
        let root = speed_factor.sqrt();
        let iteration_scale = root.clamp(0.5, 2.0);
        let budget_scale = (1.0 / root).clamp(0.75, 1.5);
        let tt_entries = (2048.0 * iteration_scale).round().clamp(512.0, 8192.0) as u32;
        let benchmark_ms = if measurement.elapsed_ms.is_finite() && measurement.elapsed_ms > 0.0 {
            measurement.elapsed_ms
        } else {
            0.001
        };
        Self {
            schema_version: CALIBRATION_SCHEMA_VERSION,
            engine_version: RISKGINE_VERSION.to_owned(),
            evaluator_version: EVALUATOR_VERSION,
            measured_at,
            benchmark_ms,
            iterations: measurement.iterations,
            evals_per_sec: evals,
            speed_factor,
            iteration_scale,
            budget_scale,
            tt_entries,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version == 0 || self.schema_version > CALIBRATION_SCHEMA_VERSION {
            return Err(format!(
                "unsupported calibration schemaVersion {}",
                self.schema_version
            ));
        }
        if self.engine_version.trim().is_empty() {
            return Err("calibration engineVersion must not be empty".to_owned());
        }
        if self.evaluator_version == 0 {
            return Err("calibration evaluatorVersion must be positive".to_owned());
        }
        if !self.evals_per_sec.is_finite() || self.evals_per_sec <= 0.0 {
            return Err("calibration evalsPerSec must be finite and positive".to_owned());
        }
        if !self.benchmark_ms.is_finite() || self.benchmark_ms <= 0.0 {
            return Err("calibration benchmarkMs must be finite and positive".to_owned());
        }
        if !self.speed_factor.is_finite() || !(0.25..=4.0).contains(&self.speed_factor) {
            return Err("calibration speedFactor out of bounds".to_owned());
        }
        if !self.iteration_scale.is_finite() || !(0.5..=2.0).contains(&self.iteration_scale) {
            return Err("calibration iterationScale out of bounds".to_owned());
        }
        if !self.budget_scale.is_finite() || !(0.75..=1.5).contains(&self.budget_scale) {
            return Err("calibration budgetScale out of bounds".to_owned());
        }
        if !(512..=8192).contains(&self.tt_entries) {
            return Err("calibration ttEntries out of bounds".to_owned());
        }
        Ok(())
    }

    /// True when the cached profile matches this build's engine/evaluator generation.
    pub fn is_current(&self) -> bool {
        self.schema_version == CALIBRATION_SCHEMA_VERSION
            && self.engine_version == RISKGINE_VERSION
            && self.evaluator_version == EVALUATOR_VERSION
    }

    /// Applies RAC scaling to an MCTS budget/iteration configuration.
    pub fn adjust_mcts_config(&self, cfg: MctsConfig) -> MctsConfig {
        let budget_ms = ((cfg.budget_ms as f32) * self.budget_scale)
            .round()
            .clamp(10.0, 5_000.0) as u64;
        let max_iterations = ((cfg.max_iterations as f32) * self.iteration_scale)
            .round()
            .clamp(1.0, 100_000.0) as usize;
        MctsConfig {
            budget_ms,
            max_iterations,
            rollout_plies: cfg.rollout_plies,
            exploration: cfg.exploration,
            tt_entries: self.tt_entries as usize,
        }
    }
}

fn calibration_grid(size: usize) -> AdjacencyTable {
    let mut vertices = Vec::with_capacity(size * size);
    let mut edges = Vec::new();
    for r in 0..size {
        for c in 0..size {
            let id = format!("{r}_{c}");
            vertices.push(Territory {
                id: id.clone(),
                nuclei: vec![],
            });
            if c + 1 < size {
                edges.push(Border {
                    from: id.clone(),
                    to: format!("{r}_{}", c + 1),
                });
            }
            if r + 1 < size {
                edges.push(Border {
                    from: id,
                    to: format!("{}_{c}", r + 1),
                });
            }
        }
    }
    AdjacencyTable::from_map(&RkmMap {
        codename: "rac-grid".to_owned(),
        display_name: "RAC Grid".to_owned(),
        author: "riskgine".to_owned(),
        vertices,
        edges,
        base_layer_png: vec![],
        text_layer_png: None,
        checksum: [0; 64],
    })
}

fn calibration_board() -> FastBoard {
    let adj = calibration_grid(6);
    let mut game = Game::new(
        "rac-bench",
        GameMode::Conquest,
        GameConstants::default(),
        palette_preset(None),
        vec![],
    )
    .expect("game");
    game.map_codename = "rac-grid".to_owned();
    let pal = game.palette.clone();
    game.add_player("p1", "RAC-1").unwrap();
    game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
    game.add_player("p2", "RAC-2").unwrap();
    game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
    let n1 = game.nations[0].identifier.id.clone();
    let n2 = game.nations[1].identifier.id.clone();
    let mut claims = Vec::new();
    for (i, tid) in ["0_0", "0_1", "0_2", "1_0", "1_1", "2_1"]
        .into_iter()
        .enumerate()
    {
        claims.push(LegacyClaim {
            identifier: StringId::new(n1.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: if i == 0 {
                    TerritoryType::Capital
                } else {
                    TerritoryType::Plain
                },
            },
        });
    }
    for (i, tid) in ["5_5", "5_4", "4_5", "3_5", "4_4"].into_iter().enumerate() {
        claims.push(LegacyClaim {
            identifier: StringId::new(n2.clone()),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: if i == 0 {
                    TerritoryType::Capital
                } else {
                    TerritoryType::Plain
                },
            },
        });
    }
    game.claims = claims;
    game.phase = GamePhase::Active;
    FastBoard::from_game(&game, &adj)
}

/// Runs a short deterministic local evaluator benchmark on a synthetic board.
pub fn measure_local_hardware() -> CalibrationMeasurement {
    let board = calibration_board();
    let weights = EvalWeights::default();
    let nations = board.nation_ids.len().max(1);
    let start = Instant::now();
    let target = Duration::from_millis(BENCHMARK_TARGET_MS);
    let mut iterations = 0u64;
    let mut acc = 0.0f32;
    loop {
        for ni in 0..nations {
            acc += evaluate_fast_board_linear(black_box(&board), &weights, ni);
        }
        iterations += nations as u64;
        // Bound the measurement on very fast machines while keeping the target duration stable.
        if iterations >= 8_000_000 || (iterations >= 256 && start.elapsed() >= target) {
            break;
        }
    }
    let elapsed = start.elapsed();
    let seconds = elapsed.as_secs_f64().max(1e-9);
    let _ = black_box(acc);
    let evals_per_sec = iterations as f64 / seconds;
    CalibrationMeasurement {
        elapsed_ms: (seconds * 1000.0) as f32,
        iterations,
        evals_per_sec,
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Benchmarks this host and produces a fresh local RAC profile.
pub fn calibrate_local() -> CalibrationProfile {
    CalibrationProfile::from_measurement(measure_local_hardware(), now_secs())
}

pub fn save_calibration(path: &Path, profile: &CalibrationProfile) -> Result<(), String> {
    profile.validate()?;
    write_json_atomic(path, profile).map_err(|e| e.to_string())
}

/// Loads a cached profile only if valid and current for this engine/evaluator version.
pub fn load_cached_calibration(path: &Path) -> Option<CalibrationProfile> {
    let raw = std::fs::read(path).ok()?;
    let profile: CalibrationProfile = serde_json::from_slice(&raw).ok()?;
    (profile.validate().is_ok() && profile.is_current()).then_some(profile)
}

/// Runs a fresh benchmark, writes the local cache, and returns the profile.
pub fn calibrate_and_save(paths: &DataPaths) -> Result<CalibrationProfile, String> {
    let profile = calibrate_local();
    save_calibration(&paths.riskgine_calibration_file(), &profile)?;
    Ok(profile)
}

/// Returns the cached local profile or calibrates once and caches it. Any cache write
/// failure is non-fatal (the caller still receives the fresh in-memory profile).
pub fn load_or_calibrate(paths: &DataPaths) -> CalibrationProfile {
    let path = paths.riskgine_calibration_file();
    if let Some(profile) = load_cached_calibration(&path) {
        return profile;
    }
    let profile = calibrate_local();
    let _ = save_calibration(&path, &profile);
    profile
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rac_profile_scales_are_bounded_and_adjust_budgets() {
        let fast = CalibrationProfile::from_measurement(
            CalibrationMeasurement {
                elapsed_ms: 5.0,
                iterations: 10_000,
                evals_per_sec: 100_000_000.0,
            },
            123,
        );
        fast.validate().unwrap();
        assert!(fast.iteration_scale >= 1.0);
        assert!(fast.budget_scale <= 1.0);
        let base = MctsConfig::default();
        let adjusted = fast.adjust_mcts_config(base);
        assert!(adjusted.budget_ms >= 10);
        assert!(adjusted.max_iterations >= base.max_iterations);
        assert_eq!(adjusted.rollout_plies, base.rollout_plies);
        assert_eq!(adjusted.tt_entries, fast.tt_entries as usize);

        let slow = CalibrationProfile::from_measurement(
            CalibrationMeasurement {
                elapsed_ms: 50.0,
                iterations: 100,
                evals_per_sec: 1.0,
            },
            123,
        );
        slow.validate().unwrap();
        assert!(slow.iteration_scale <= 1.0);
        assert!(slow.budget_scale >= 1.0);
        let adjusted_slow = slow.adjust_mcts_config(base);
        assert!(adjusted_slow.max_iterations <= base.max_iterations);
    }

    #[test]
    fn calibration_cache_roundtrips_and_rejects_stale_profiles() {
        let base = std::env::temp_dir().join(format!(
            "riskgine_cal_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = DataPaths::new(&base);
        let path = paths.riskgine_calibration_file();
        let profile = CalibrationProfile::from_measurement(
            CalibrationMeasurement {
                elapsed_ms: 10.0,
                iterations: 5_000,
                evals_per_sec: 500_000.0,
            },
            99,
        );
        save_calibration(&path, &profile).unwrap();
        let loaded = load_cached_calibration(&path).unwrap();
        assert_eq!(loaded, profile);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("evalsPerSec"));
        assert!(!raw.contains("gpu") && !raw.contains("cpu_model"));
        let mut stale = profile;
        stale.evaluator_version = EVALUATOR_VERSION.saturating_sub(1);
        save_calibration(&path, &stale).unwrap();
        assert!(load_cached_calibration(&path).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn local_benchmark_produces_valid_profile() {
        let profile = calibrate_local();
        profile.validate().unwrap();
        assert!(profile.evals_per_sec.is_finite() && profile.evals_per_sec > 0.0);
        assert!(profile.iterations > 0);
    }
}
