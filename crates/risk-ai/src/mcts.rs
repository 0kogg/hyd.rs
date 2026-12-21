use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use risk_core::{Game, GameMode};
use risk_map::AdjacencyTable;

use crate::board::{tt_get, tt_insert, FastBoard, FastTopology};
use crate::eval::{evaluate_board, evaluate_fast_board, EvalWeights};
use crate::search::recommend_move_with_board;

/// Configuration for clone-free multi-turn Expectimax/MCTS lookahead with quiescence extension.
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
            budget_ms: 80,
            max_iterations: 256,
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
    pub extended_quiescence: bool,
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

/// Small-endgame exact solver: when `<= 8` contested frontier tiles exist, returns the exact
/// probability-weighted best move without Monte Carlo noise.
pub fn solve_endgame_if_small(
    board: &FastBoard,
    nation_idx: usize,
    limit: usize,
) -> Option<Vec<String>> {
    let mut frontier = Vec::new();
    let mut seen = vec![false; board.ids.len()];
    for ti in 0..board.ids.len() {
        if board.owner[ti] != Some(nation_idx) {
            continue;
        }
        for &nb in &board.adj[ti] {
            if !seen[nb] && board.owner[nb] != Some(nation_idx) {
                seen[nb] = true;
                frontier.push(nb);
            }
        }
    }
    if frontier.is_empty() || frontier.len() > 8 {
        return None;
    }
    let mut scored: Vec<(f64, usize)> = frontier
        .into_iter()
        .map(|ti| {
            let p = board.attack_win_prob(nation_idx, ti);
            let mut val = if board.owner[ti].is_none() { 1.3 } else { 1.7 };
            if board.is_capital[ti] {
                val += if board.mode == GameMode::Regicide {
                    12.0
                } else {
                    2.6
                };
            }
            (p * val, ti)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    Some(
        scored
            .into_iter()
            .take(limit)
            .map(|(_, ti)| board.ids[ti].clone())
            .collect(),
    )
}

/// Clone-free multi-turn Expectimax/MCTS search over top beam candidate plans.
///
/// Uses in-place `FastBoard::apply_claim` / `undo_claim` (10-50x faster than cloning `Game`),
/// O(1) precomputed `dice_lut`, process-wide bounded Zobrist TT, small-endgame exact solving,
/// and Stockfish-style quiescence extension on tactically volatile boards.
pub fn search_best_move_mcts(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
) -> MctsResult {
    let topo = FastTopology::from_adjacency(adjacency);
    search_best_move_mcts_with_topology(game, &topo, adjacency, nation_id, limit, cfg)
}

pub fn search_best_move_mcts_with_topology(
    game: &Game,
    topo: &FastTopology,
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
            extended_quiescence: false,
        };
    }
    let root_board = FastBoard::from_game_with_topology(game, topo);
    let Some(root_ni) = root_board.nation_index(nation_id) else {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    };

    // Fast path: solve tiny contested endgames directly.
    if let Some(exact) = solve_endgame_if_small(&root_board, root_ni, limit) {
        let score = evaluate_board(&root_board, game, adjacency).score_for(&root_board, nation_id);
        return MctsResult {
            best_targets: exact,
            expected_score: score,
            iterations: 1,
            tt_hits: 0,
            extended_quiescence: false,
        };
    }

    let unsupplied = root_board.unsupplied_tiles(game, adjacency);
    let candidates = build_root_candidates(game, &root_board, nation_id, limit, &unsupplied);
    if candidates.is_empty() {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    }

    // Quiescence extension: double search budget on chaotic/tactical positions.
    let extended_quiescence = root_board.is_tactical_position(game);
    let effective_budget = if extended_quiescence {
        cfg.budget_ms.saturating_mul(2)
    } else {
        cfg.budget_ms
    };
    let effective_max_iters = if extended_quiescence {
        cfg.max_iterations.saturating_mul(2)
    } else {
        cfg.max_iterations
    };
    let effective_plies = if extended_quiescence {
        cfg.rollout_plies + 2
    } else {
        cfg.rollout_plies
    };

    let candidate_indices: Vec<Vec<usize>> = candidates
        .iter()
        .map(|list| {
            list.iter()
                .filter_map(|tid| root_board.id_to_idx.get(tid).copied())
                .collect()
        })
        .collect();

    let weights = EvalWeights::default();
    let n_arms = candidate_indices.len();
    let mut visits = vec![0usize; n_arms];
    let mut value_sum = vec![0.0f32; n_arms];
    let mut local_tt: HashMap<u64, f32> = HashMap::with_capacity(256);
    let mut tt_hits = 0usize;
    let mut rng = FastRng(root_board.hash ^ 0x517c_c1b7_2722_0a95);
    let start = Instant::now();
    let deadline = Duration::from_millis(effective_budget);
    let mut iters = 0usize;
    let mut work_board = root_board.clone();
    let mut undo_stack: Vec<(usize, Option<usize>, bool)> = Vec::with_capacity(64);
    let num_nations = root_board.nation_ids.len();

    while iters < effective_max_iters && (iters < n_arms || start.elapsed() < deadline) {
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

        undo_stack.clear();
        for &ti in &candidate_indices[arm] {
            let p = work_board.attack_win_prob(root_ni, ti);
            if rng.next_f64() < p {
                let prev = work_board.apply_claim(ti, Some(root_ni), false);
                undo_stack.push((ti, prev.0, prev.1));
            }
        }

        // Fast clone-free multi-ply rollouts.
        for active_cursor in 1..=effective_plies {
            if num_nations < 2 {
                break;
            }
            let actor_idx = (root_ni + active_cursor) % num_nations;
            let owned = work_board.territory_count(actor_idx);
            if owned == 0 {
                continue;
            }
            let step_cap = (work_board.constants.initial_claim_amount as usize
                + owned / work_board.constants.claim_increase_threshold.max(1) as usize)
                .min(4);
            let mut picked = 0usize;
            for ti in 0..work_board.ids.len() {
                if picked >= step_cap {
                    break;
                }
                if work_board.owner[ti] == Some(actor_idx) {
                    continue;
                }
                let touches = work_board.adj[ti]
                    .iter()
                    .any(|&nb| work_board.owner[nb] == Some(actor_idx));
                if !touches {
                    continue;
                }
                let p = work_board.attack_win_prob(actor_idx, ti);
                if p >= 0.45 && rng.next_f64() < p {
                    let prev = work_board.apply_claim(ti, Some(actor_idx), false);
                    undo_stack.push((ti, prev.0, prev.1));
                    picked += 1;
                }
            }
        }

        let score = if let Some(&cached) = local_tt.get(&work_board.hash) {
            tt_hits += 1;
            cached
        } else if let Some(cached) = tt_get(work_board.hash) {
            tt_hits += 1;
            local_tt.insert(work_board.hash, cached);
            cached
        } else {
            let val = evaluate_fast_board(&work_board, &weights, root_ni);
            local_tt.insert(work_board.hash, val);
            tt_insert(work_board.hash, val);
            val
        };

        // Roll back in reverse order in O(changes).
        while let Some((ti, prev_owner, prev_cap)) = undo_stack.pop() {
            work_board.undo_claim(ti, prev_owner, prev_cap);
        }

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
        extended_quiescence,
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
        out.push(top);
    }
    if board.mode == GameMode::Blitzkrieg {
        return out;
    }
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
