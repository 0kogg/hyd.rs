use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use risk_core::Game;
use risk_map::AdjacencyTable;

use crate::board::{splitmix64, CampaignCache, EvalKey, FastBoard, FastTopology};
use crate::eval::{evaluate_board, evaluate_fast_board_with_campaign, EvalWeights};
use crate::search::{exact_expected_delta_for_targets, recommend_move_beam_all, tile_ev};

/// Configuration for clone-free recursive multiplayer MCTS / Expectimax search.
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

/// Result returned by `search_best_move_mcts*`.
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

/// Arena-allocated node in the multiplayer Max^n MCTS tree.
struct TreeNode {
    actor_idx: usize,
    /// Candidate moves at this node (`Vec<tile_idx>`), generated lazily.
    moves: Vec<Vec<usize>>,
    /// Paired child node indices (parallel to expanded prefix of `moves`).
    children: Vec<usize>,
    visits: u32,
    /// Per-nation accumulated delta vector (Max^n: each actor maximizes its own slot).
    value_sum: Vec<f32>,
    depth: u8,
}

impl TreeNode {
    fn new(actor_idx: usize, n_nations: usize, depth: u8) -> Self {
        Self {
            actor_idx,
            moves: Vec::new(),
            children: Vec::new(),
            visits: 0,
            value_sum: vec![0.0; n_nations],
            depth,
        }
    }
}

const MAX_TREE_DEPTH: u8 = 3;
const MAX_TREE_NODES: usize = 512;

/// True exact small-endgame Expectimax solver: when `<= 6` legal frontier tiles exist,
/// enumerates every subset of size `limit.min(f)` and evaluates exact probability-weighted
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
    let base_score = crate::eval::evaluate_fast_board(board, &weights, nation_idx);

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
                .or_insert_with(|| crate::eval::evaluate_fast_board(&work, &weights, nation_idx));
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

/// Convenience wrapper constructing a `FastTopology` once when callers do not cache it.
pub fn search_best_move_mcts(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
) -> MctsResult {
    let topo = Arc::new(FastTopology::from_adjacency(adjacency));
    search_best_move_mcts_with_arc(game, topo, adjacency, nation_id, limit, cfg)
}

/// Backwards-compatible wrapper accepting `&FastTopology`.
pub fn search_best_move_mcts_with_topology(
    game: &Game,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
) -> MctsResult {
    search_best_move_mcts_with_arc(
        game,
        Arc::new(topo.clone()),
        adjacency,
        nation_id,
        limit,
        cfg,
    )
}

/// Zero-copy recursive multiplayer Max^n MCTS with progressive widening, Campaign-cached
/// leaf evaluation, legal alliance-aware rollouts (70/20/10 policy), and absolute deadline.
pub fn search_best_move_mcts_with_arc(
    game: &Game,
    topo: Arc<FastTopology>,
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
    let root_board = FastBoard::from_game_with_arc(game, topo);
    let Some(root_ni) = root_board.nation_index(nation_id) else {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    };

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
    let camp_cache = CampaignCache::build(game, &root_board, &unsupplied);
    let root_candidates = build_root_candidates(game, &root_board, nation_id, limit, &unsupplied);
    if root_candidates.is_empty() {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    }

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

    let root_moves: Vec<Vec<usize>> = root_candidates
        .iter()
        .map(|list| {
            list.iter()
                .filter_map(|tid| root_board.id_to_idx().get(tid).copied())
                .collect()
        })
        .collect();

    let weights = EvalWeights::default();
    let num_nations = root_board.nation_ids.len().max(1);
    let base_scores: Vec<f32> = (0..num_nations)
        .map(|ni| evaluate_fast_board_with_campaign(&root_board, &camp_cache, &weights, ni))
        .collect();

    let mut local_tt: HashMap<EvalKey, f32> = HashMap::with_capacity(512);
    for (ni, &bs) in base_scores.iter().enumerate() {
        local_tt.insert(root_board.eval_key(ni), bs);
    }

    let mut arena: Vec<TreeNode> = Vec::with_capacity(64);
    let mut root_node = TreeNode::new(root_ni, num_nations, 0);
    root_node.moves = root_moves;
    arena.push(root_node);

    // Pre-expand all root arms and seed each with exact analytical root Expectimax EV.
    for cand in root_candidates.iter().take(arena[0].moves.len()) {
        let next_actor = next_alive_actor(&root_board, root_ni);
        let child_id = arena.len();
        let mut child = TreeNode::new(next_actor, num_nations, 1);
        let root_ev = exact_expected_delta_for_targets(
            game,
            &root_board,
            root_ni,
            cand,
            &unsupplied,
            &weights,
            &mut local_tt,
        );
        child.visits = 1;
        child.value_sum[root_ni] = root_ev;
        arena.push(child);
        arena[0].children.push(child_id);
        arena[0].visits += 1;
        arena[0].value_sum[root_ni] += root_ev;
    }

    let mut tt_hits = 0usize;
    let mut rng = FastRng(root_board.hash ^ root_board.rules_hash ^ 0x517c_c1b7_2722_0a95);
    let mut work_board = root_board.clone();
    let mut undo_stack: Vec<(usize, Option<usize>, bool)> = Vec::with_capacity(96);
    let mut path: Vec<usize> = Vec::with_capacity(8);
    let mut iters = 0usize;

    while iters < effective_max_iters && start.elapsed() < deadline {
        path.clear();
        let mark = undo_stack.len();
        let mut cur_id = 0usize;
        path.push(cur_id);

        // Selection + Progressive Widening down the Max^n tree.
        loop {
            let depth = arena[cur_id].depth;
            let actor = arena[cur_id].actor_idx;
            if depth >= MAX_TREE_DEPTH || num_nations < 2 {
                break;
            }
            if arena[cur_id].moves.is_empty() && cur_id != 0 {
                let step_cap = work_board.claim_allowance(actor).min(3);
                arena[cur_id].moves =
                    generate_node_moves(game, &work_board, actor, step_cap, &unsupplied, 4);
            }
            if arena[cur_id].moves.is_empty() {
                break;
            }
            let max_expanded = progressive_widening_limit(
                arena[cur_id].visits,
                arena[cur_id].moves.len(),
                cur_id == 0,
            );
            if arena[cur_id].children.len() < max_expanded && arena.len() < MAX_TREE_NODES {
                // Expand next unvisited candidate move.
                let m_idx = arena[cur_id].children.len();
                let move_tiles = arena[cur_id].moves[m_idx].clone();
                for &ti in &move_tiles {
                    let p = work_board.attack_win_prob_with_game(game, actor, ti, &unsupplied);
                    if p > 0.0 && rng.next_f64() < p {
                        work_board.apply_capture_with_rules(ti, actor, &mut undo_stack);
                    }
                }
                let next_actor = next_alive_actor(&work_board, actor);
                let child_id = arena.len();
                arena.push(TreeNode::new(next_actor, num_nations, depth + 1));
                arena[cur_id].children.push(child_id);
                path.push(child_id);
                break;
            }

            // Select existing child via UCB1 using the current actor's own value slot (Max^n).
            let parent_log = (arena[cur_id].visits.max(1) as f32).ln().max(1.0);
            let mut best_pos = 0usize;
            let mut best_ucb = f32::NEG_INFINITY;
            for (pos, &cid) in arena[cur_id].children.iter().enumerate() {
                let c = &arena[cid];
                let v = c.visits.max(1) as f32;
                let mean = c.value_sum[actor] / v;
                let ucb = mean + cfg.exploration * (parent_log / v).sqrt();
                if ucb > best_ucb {
                    best_ucb = ucb;
                    best_pos = pos;
                }
            }
            let move_tiles = arena[cur_id].moves[best_pos].clone();
            for &ti in &move_tiles {
                let p = work_board.attack_win_prob_with_game(game, actor, ti, &unsupplied);
                if p > 0.0 && rng.next_f64() < p {
                    work_board.apply_capture_with_rules(ti, actor, &mut undo_stack);
                }
            }
            cur_id = arena[cur_id].children[best_pos];
            path.push(cur_id);
        }

        // Legal ranked policy rollouts (70% #1 / 20% #2 / 10% #3-#4) from the leaf.
        let mut cursor_actor = arena[cur_id].actor_idx;
        let remaining_plies = effective_plies.saturating_sub(arena[cur_id].depth as usize);
        for _ply in 0..remaining_plies {
            if num_nations < 2 {
                break;
            }
            let step_cap = work_board.claim_allowance(cursor_actor).min(4);
            if step_cap > 0 {
                for _s in 0..step_cap {
                    let mut frontier = work_board.legal_frontier(cursor_actor);
                    if frontier.is_empty() {
                        break;
                    }
                    let mut ranked: Vec<(f64, usize)> = frontier
                        .drain(..)
                        .map(|ti| {
                            (
                                tile_ev(game, &work_board, cursor_actor, ti, &unsupplied, &[]),
                                ti,
                            )
                        })
                        .collect();
                    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
                    let pick_idx = sample_policy_rank(ranked.len(), &mut rng);
                    let ti = ranked[pick_idx].1;
                    let p =
                        work_board.attack_win_prob_with_game(game, cursor_actor, ti, &unsupplied);
                    if p > 0.0 && rng.next_f64() < p {
                        work_board.apply_capture_with_rules(ti, cursor_actor, &mut undo_stack);
                    }
                }
            }
            cursor_actor = next_alive_actor(&work_board, cursor_actor);
        }

        // Multi-nation delta vector backup (Max^n).
        let mut deltas = vec![0.0f32; num_nations];
        for (ni, delta_slot) in deltas.iter_mut().enumerate() {
            let key = work_board.eval_key(ni);
            let abs_score = if let Some(&cached) = local_tt.get(&key) {
                tt_hits += 1;
                cached
            } else {
                let val = evaluate_fast_board_with_campaign(&work_board, &camp_cache, &weights, ni);
                local_tt.insert(key, val);
                val
            };
            *delta_slot = abs_score - base_scores[ni];
        }

        work_board.rollback_to(&mut undo_stack, mark);

        for &nid in &path {
            let node = &mut arena[nid];
            node.visits += 1;
            for (ni, &d) in deltas.iter().enumerate() {
                node.value_sum[ni] += d;
            }
        }
        iters += 1;
    }

    // Pick root child with highest mean delta (robust tie-break on visit count).
    let mut best_pos = 0usize;
    let mut best_mean = f32::NEG_INFINITY;
    let mut best_visits = 0u32;
    for (pos, &cid) in arena[0].children.iter().enumerate() {
        let c = &arena[cid];
        if c.visits == 0 {
            continue;
        }
        let mean = c.value_sum[root_ni] / c.visits as f32;
        if mean > best_mean + 1e-4 || ((mean - best_mean).abs() <= 1e-4 && c.visits > best_visits) {
            best_mean = mean;
            best_visits = c.visits;
            best_pos = pos;
        }
    }

    MctsResult {
        best_targets: root_candidates[best_pos].clone(),
        expected_score: if best_mean.is_finite() {
            best_mean
        } else {
            0.0
        },
        iterations: iters.max(1),
        tt_hits,
        extended_quiescence,
    }
}

#[inline]
fn progressive_widening_limit(visits: u32, total_moves: usize, is_root: bool) -> usize {
    if is_root {
        return total_moves;
    }
    ((2.0 * (visits.max(1) as f32).sqrt()).floor() as usize)
        .max(1)
        .min(total_moves)
}

#[inline]
fn next_alive_actor(board: &FastBoard, current: usize) -> usize {
    let n = board.nation_ids.len();
    if n <= 1 {
        return current;
    }
    for step in 1..=n {
        let cand = (current + step) % n;
        if board.territory_count(cand) > 0 {
            return cand;
        }
    }
    current
}

fn generate_node_moves(
    game: &Game,
    board: &FastBoard,
    actor_idx: usize,
    limit: usize,
    unsupplied: &BTreeSet<String>,
    max_plans: usize,
) -> Vec<Vec<usize>> {
    if limit == 0 || actor_idx >= board.nation_ids.len() {
        return Vec::new();
    }
    let nid = &board.nation_ids[actor_idx];
    let plans = recommend_move_beam_all(game, board, nid, limit, unsupplied, max_plans);
    plans
        .into_iter()
        .map(|list| {
            list.into_iter()
                .filter_map(|tid| board.id_to_idx().get(&tid).copied())
                .collect()
        })
        .filter(|v: &Vec<usize>| !v.is_empty())
        .collect()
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
    let mut out = recommend_move_beam_all(game, board, nation_id, limit, unsupplied, 6);
    if out.is_empty() || board.mode == risk_core::GameMode::Blitzkrieg {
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
