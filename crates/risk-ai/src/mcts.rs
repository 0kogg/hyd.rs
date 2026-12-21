use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use risk_core::{Game, GameMode, TerritoryType};
use risk_map::AdjacencyTable;

use crate::board::{FastBoard, FastTopology};
use crate::eval::evaluate_board;
use crate::search::recommend_move_with_board;

/// Configuration for time-budgeted multi-turn Expectimax/MCTS lookahead.
#[derive(Clone, Copy, Debug)]
pub struct MctsConfig {
    pub budget_ms: u64,
    pub max_iterations: usize,
    pub rollout_plies: usize,
    pub exploration: f32,
}

impl Default for MctsConfig {
    fn default() -> Self {
        Self {
            budget_ms: 120,
            max_iterations: 64,
            rollout_plies: 4,
            exploration: 1.15,
        }
    }
}

/// Result returned by `search_best_move_mcts`.
#[derive(Clone, Debug)]
pub struct MctsResult {
    pub best_targets: Vec<String>,
    pub expected_score: f32,
    pub iterations: usize,
    pub tt_hits: usize,
}

/// Lightweight deterministic xorshift64 RNG (zero extra dependencies inside rollouts).
struct FastRng(u64);

impl FastRng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0.max(0x9e37_79b9_7f4a_7c15);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

/// Multi-turn Expectimax/MCTS search over top beam candidate plans using exact `dice_lut`
/// capture probabilities and a Zobrist transposition table.
///
/// Generates diverse candidate turn lines from the root, then runs UCB1-guided multi-ply
/// lookahead rollouts (alternating active player turns) within `cfg.budget_ms`.
pub fn search_best_move_mcts(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
) -> MctsResult {
    if limit == 0 {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
        };
    }
    let topo = FastTopology::from_adjacency(adjacency);
    let root_board = FastBoard::from_game_with_topology(game, &topo);
    let Some(root_ni) = root_board.nation_index(nation_id) else {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
        };
    };

    let unsupplied = root_board.unsupplied_tiles(game, adjacency);
    let candidates = build_root_candidates(game, &root_board, nation_id, limit, &unsupplied);
    if candidates.is_empty() {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
        };
    }
    if candidates.len() == 1 {
        return MctsResult {
            best_targets: candidates[0].clone(),
            expected_score: evaluate_board(&root_board, game, adjacency)
                .score_for(&root_board, nation_id),
            iterations: 1,
            tt_hits: 0,
        };
    }

    let n_arms = candidates.len();
    let mut visits = vec![0usize; n_arms];
    let mut value_sum = vec![0.0f32; n_arms];
    let mut tt: HashMap<u64, f32> = HashMap::new();
    let mut tt_hits = 0usize;
    let mut rng = FastRng(root_board.hash ^ 0x517c_c1b7_2722_0a95);
    let start = Instant::now();
    let deadline = Duration::from_millis(cfg.budget_ms);
    let mut iters = 0usize;

    while iters < cfg.max_iterations && (iters < n_arms || start.elapsed() < deadline) {
        let arm = if iters < n_arms {
            iters
        } else {
            let log_t = (iters as f32).ln().max(1.0);
            let mut best_arm = 0usize;
            let mut best_ucb = f32::NEG_INFINITY;
            for i in 0..n_arms {
                let v = visits[i].max(1) as f32;
                let mean = value_sum[i] / v;
                let ucb = mean + cfg.exploration * (log_t / v).sqrt();
                if ucb > best_ucb {
                    best_ucb = ucb;
                    best_arm = i;
                }
            }
            best_arm
        };

        let mut sim = game.clone();
        apply_stochastic_targets(
            &mut sim,
            &root_board,
            root_ni,
            nation_id,
            &candidates[arm],
            &unsupplied,
            &mut rng,
        );

        // Multi-ply alternating rollout with surviving nations.
        let num_nations = root_board.nation_ids.len();
        for active_cursor in 1..=cfg.rollout_plies {
            if num_nations < 2 {
                break;
            }
            let actor_idx = (root_ni + active_cursor) % num_nations;
            let actor_id = &root_board.nation_ids[actor_idx];
            let sb = FastBoard::from_game_with_topology(&sim, &topo);
            if sb.territory_count(actor_idx) == 0 {
                continue;
            }
            let step_limit = sim.allowed_claim_amount(actor_id, adjacency).min(4) as usize;
            if step_limit == 0 {
                continue;
            }
            let su = sb.unsupplied_tiles(&sim, adjacency);
            let move_tids = recommend_move_with_board(&sim, &sb, actor_id, step_limit, &su);
            apply_stochastic_targets(
                &mut sim, &sb, actor_idx, actor_id, &move_tids, &su, &mut rng,
            );
        }

        let leaf_board = FastBoard::from_game_with_topology(&sim, &topo);
        let score = if let Some(&cached) = tt.get(&leaf_board.hash) {
            tt_hits += 1;
            cached
        } else {
            let val =
                evaluate_board(&leaf_board, &sim, adjacency).score_for(&leaf_board, nation_id);
            tt.insert(leaf_board.hash, val);
            val
        };

        visits[arm] += 1;
        value_sum[arm] += score;
        iters += 1;
    }

    let mut best_arm = 0usize;
    let mut best_mean = f32::NEG_INFINITY;
    for i in 0..n_arms {
        if visits[i] == 0 {
            continue;
        }
        let mean = value_sum[i] / visits[i] as f32;
        if mean > best_mean {
            best_mean = mean;
            best_arm = i;
        }
    }

    MctsResult {
        best_targets: candidates[best_arm].clone(),
        expected_score: best_mean,
        iterations: iters,
        tt_hits,
    }
}

fn build_root_candidates(
    game: &Game,
    board: &FastBoard,
    nation_id: &str,
    limit: usize,
    unsupplied: &BTreeSet<String>,
) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let top = recommend_move_with_board(game, board, nation_id, limit, unsupplied);
    if !top.is_empty() {
        out.push(top.clone());
    }
    if board.mode == GameMode::Blitzkrieg {
        return out;
    }
    // Generate alternative subsets by excluding each top target in turn (diverse opening arms).
    let Some(ni) = board.nation_index(nation_id) else {
        return out;
    };
    let mut frontier: Vec<(f64, usize)> = Vec::new();
    let mut seen = vec![false; board.ids.len()];
    for ti in 0..board.ids.len() {
        if board.owner[ti] != Some(ni) {
            continue;
        }
        for &nb in &board.adj[ti] {
            if !seen[nb] && board.owner[nb] != Some(ni) {
                seen[nb] = true;
                let p = board.attack_win_prob_with_game(game, ni, nb, unsupplied);
                let base = if board.owner[nb].is_none() {
                    1.35
                } else {
                    1.65
                };
                frontier.push((base * p, nb));
            }
        }
    }
    frontier.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pool: Vec<String> = frontier
        .into_iter()
        .take(limit + 4)
        .map(|(_, i)| board.ids[i].clone())
        .collect();
    if pool.len() > limit {
        for skip_idx in 0..limit.min(3) {
            let mut alt: Vec<String> = pool
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != skip_idx)
                .map(|(_, s)| s.clone())
                .take(limit)
                .collect();
            alt.sort();
            let dup = out.iter().any(|existing| {
                let mut e = existing.clone();
                e.sort();
                e == alt
            });
            if !dup && !alt.is_empty() {
                out.push(alt);
            }
        }
    }
    out
}

fn apply_stochastic_targets(
    game: &mut Game,
    board: &FastBoard,
    nation_idx: usize,
    nation_id: &str,
    targets: &[String],
    unsupplied: &BTreeSet<String>,
    rng: &mut FastRng,
) {
    for tid in targets {
        let Some(&ti) = board.id_to_idx.get(tid) else {
            continue;
        };
        if board.owner[ti] == Some(nation_idx) {
            continue;
        }
        let p = board.attack_win_prob_with_game(game, nation_idx, ti, unsupplied);
        if rng.next_f64() < p {
            game.claims
                .retain(|c| c.territory.identity.raw_value != *tid);
            game.claims.push(risk_core::LegacyClaim {
                identifier: risk_core::StringId::new(nation_id),
                territory: risk_core::LegacyClaimedTerritory {
                    identity: risk_core::LegacyTerritoryIdentity {
                        raw_value: tid.clone(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            });
        }
    }
}
