use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use risk_core::Game;
use risk_map::AdjacencyTable;

use crate::board::{splitmix64, EvalKey, FastBoard, FastTopology};
use crate::eval::{evaluate_board, evaluate_fast_board, EvalWeights};
use crate::search::{exact_expected_delta_for_targets, recommend_move_beam_all, tile_ev};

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

/// Unbiased SplitMix64 PRNG (handles zero seed safely with full 64-bit avalanche).
struct FastRng(u64);

impl FastRng {
    #[inline]
    fn next_u64(&mut self) -> u64 {
        let z = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.0 = z;
        splitmix64(z)
    }

    #[inline]
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

/// True exact small-endgame Expectimax solver: when `<= 6` legal frontier tiles exist,
/// enumerates every non-empty subset up to `limit` and evaluates exact probability-weighted
/// EV over all 2^k dice outcome branches (zero Monte Carlo noise).
pub fn solve_endgame_if_small(
    board: &FastBoard,
    nation_idx: usize,
    limit: usize,
) -> Option<Vec<String>> {
    if limit == 0 {
        return None;
    }
    let frontier = board.legal_frontier(nation_idx);
    if frontier.is_empty() || frontier.len() > 6 {
        return None;
    }
    let weights = EvalWeights::default();
    let f = frontier.len();
    let take_k = limit.min(f);
    let mut best_ev = f32::NEG_INFINITY;
    let mut best_subset: Vec<usize> = Vec::new();
    let mut work = board.clone();
    let mut undo_stack = Vec::with_capacity(f + 4);
    let mut tt: HashMap<EvalKey, f32> = HashMap::new();
    let base_score = evaluate_fast_board(board, &weights, nation_idx);

    for mask in 1usize..(1usize << f) {
        if mask.count_ones() as usize != take_k {
            continue;
        }
        let mut chosen: Vec<(usize, f64)> = Vec::with_capacity(take_k);
        for (bit, &ti) in frontier.iter().enumerate() {
            if (mask >> bit) & 1 == 1 {
                let p = board.attack_win_prob(nation_idx, ti);
                chosen.push((ti, p));
            }
        }
        let mut ev = 0.0f64;
        for out_mask in 0usize..(1usize << chosen.len()) {
            let mut bprob = 1.0f64;
            for (bit, &(_, p)) in chosen.iter().enumerate() {
                bprob *= if (out_mask >> bit) & 1 == 1 {
                    p
                } else {
                    1.0 - p
                };
            }
            if bprob < 1e-9 {
                continue;
            }
            let mark = undo_stack.len();
            for (bit, &(ti, _)) in chosen.iter().enumerate() {
                if (out_mask >> bit) & 1 == 1 {
                    work.apply_capture_with_rules(ti, nation_idx, &mut undo_stack);
                }
            }
            let key = work.eval_key(nation_idx);
            let s = *tt
                .entry(key)
                .or_insert_with(|| evaluate_fast_board(&work, &weights, nation_idx));
            ev += bprob * (s - base_score) as f64;
            work.rollback_to(&mut undo_stack, mark);
        }
        if (ev as f32) > best_ev {
            best_ev = ev as f32;
            best_subset = chosen.into_iter().map(|(ti, _)| ti).collect();
        }
    }

    if best_subset.is_empty() {
        return None;
    }
    Some(
        best_subset
            .into_iter()
            .map(|ti| board.ids()[ti].clone())
            .collect(),
    )
}

/// Clone-free hybrid Expectimax/MCTS search over multiple beam candidate plans (including
/// multiple Blitzkrieg snakes), using collision-safe per-search `EvalKey` caching, legal
/// alliance-aware multiplayer rollouts (70/20/10 ranked policy), and an absolute deadline.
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
    let start = Instant::now();
    if limit == 0 {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    }
    let root_board = FastBoard::from_game_with_arc(game, Arc::new(topo.clone()));
    let Some(root_ni) = root_board.nation_index(nation_id) else {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    };

    // Fast path: exact Expectimax solve for small contested endgames.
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

    // Quiescence extension: give volatile boards (exposed capital / live Nuclear Silo) more time.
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
    let deadline = Duration::from_millis(effective_budget);

    let candidate_indices: Vec<Vec<usize>> = candidates
        .iter()
        .map(|list| {
            list.iter()
                .filter_map(|tid| root_board.id_to_idx().get(tid).copied())
                .collect()
        })
        .collect();

    let weights = EvalWeights::default();
    let n_arms = candidate_indices.len();
    let mut visits = vec![0usize; n_arms];
    let mut value_sum = vec![0.0f32; n_arms];
    let mut local_tt: HashMap<EvalKey, f32> = HashMap::with_capacity(256);
    let mut tt_hits = 0usize;
    let mut rng = FastRng(root_board.hash ^ root_board.rules_hash ^ 0x517c_c1b7_2722_0a95);
    let mut iters = 0usize;
    let mut work_board = root_board.clone();
    let mut undo_stack: Vec<(usize, Option<usize>, bool)> = Vec::with_capacity(64);
    let num_nations = root_board.nation_ids.len();

    let base_score = evaluate_fast_board(&root_board, &weights, root_ni);
    local_tt.insert(root_board.eval_key(root_ni), base_score);

    // Seed each arm with its analytical root Expectimax delta (same scale as rollout deltas).
    if n_arms == 1 || start.elapsed() < deadline {
        for (i, list) in candidates.iter().enumerate() {
            let root_ev = exact_expected_delta_for_targets(
                game,
                &root_board,
                root_ni,
                list,
                &unsupplied,
                &weights,
                &mut local_tt,
            );
            value_sum[i] += root_ev;
            visits[i] += 1;
        }
    }

    while iters < effective_max_iters && start.elapsed() < deadline {
        let log_t = ((iters + n_arms) as f32).ln().max(1.0);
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

        let mark = undo_stack.len();
        for &ti in &candidate_indices[best_arm] {
            let p = work_board.attack_win_prob_with_game(game, root_ni, ti, &unsupplied);
            if p > 0.0 && rng.next_f64() < p {
                work_board.apply_capture_with_rules(ti, root_ni, &mut undo_stack);
            }
        }

        // Legal, ranked policy-based multiplayer rollouts (70% #1 / 20% #2 / 10% #3-#4).
        for active_cursor in 1..=effective_plies {
            if num_nations < 2 {
                break;
            }
            let actor_idx = (root_ni + active_cursor) % num_nations;
            let step_cap = work_board.claim_allowance(actor_idx).min(4);
            if step_cap == 0 {
                continue;
            }
            for _s in 0..step_cap {
                let mut frontier = work_board.legal_frontier(actor_idx);
                if frontier.is_empty() {
                    break;
                }
                let mut ranked: Vec<(f64, usize)> = frontier
                    .drain(..)
                    .map(|ti| {
                        let score = tile_ev(game, &work_board, actor_idx, ti, &unsupplied, &[]);
                        (score, ti)
                    })
                    .collect();
                ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
                let pick_idx = sample_policy_rank(ranked.len(), &mut rng);
                let ti = ranked[pick_idx].1;
                let p = work_board.attack_win_prob_with_game(game, actor_idx, ti, &unsupplied);
                if p > 0.0 && rng.next_f64() < p {
                    work_board.apply_capture_with_rules(ti, actor_idx, &mut undo_stack);
                }
            }
        }

        let key = work_board.eval_key(root_ni);
        let abs_score = if let Some(&cached) = local_tt.get(&key) {
            tt_hits += 1;
            cached
        } else {
            let val = evaluate_fast_board(&work_board, &weights, root_ni);
            local_tt.insert(key, val);
            val
        };

        work_board.rollback_to(&mut undo_stack, mark);

        visits[best_arm] += 1;
        value_sum[best_arm] += abs_score - base_score;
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
        iterations: iters.max(1),
        tt_hits,
        extended_quiescence,
    }
}

/// 70% #1 / 20% #2 / 10% #3-#4 rollout policy sampling.
#[inline]
fn sample_policy_rank(len: usize, rng: &mut FastRng) -> usize {
    if len <= 1 {
        return 0;
    }
    let r = rng.next_f64();
    if r < 0.70 {
        0
    } else if r < 0.90 {
        1
    } else if len >= 4 {
        2 + ((rng.next_u64() as usize) % 2)
    } else {
        len - 1
    }
}

fn build_root_candidates(
    game: &Game,
    board: &FastBoard,
    nation_id: &str,
    limit: usize,
    unsupplied: &BTreeSet<String>,
) -> Vec<Vec<String>> {
    // Always generate multiple distinct beam plans (including diverse Blitzkrieg snakes!).
    let mut out = recommend_move_beam_all(game, board, nation_id, limit, unsupplied, 6);
    if out.is_empty() {
        return out;
    }
    if board.mode == risk_core::GameMode::Blitzkrieg {
        return out;
    }
    let Some(ni) = board.nation_index(nation_id) else {
        return out;
    };
    let frontier = board.legal_frontier(ni);
    let mut scored: Vec<(f64, usize)> = frontier
        .into_iter()
        .map(|nb| (tile_ev(game, board, ni, nb, unsupplied, &[]), nb))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pool: Vec<String> = scored
        .into_iter()
        .take(limit + 4)
        .map(|(_, i)| board.ids()[i].clone())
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
