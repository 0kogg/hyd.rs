use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use risk_core::Game;
use risk_map::AdjacencyTable;

use crate::board::{splitmix64, CampaignCache, EvalKey, FastBoard, FastTopology};
use crate::eval::{evaluate_board, evaluate_fast_board_with_campaign, EvalWeights};
use crate::search::{
    exact_expected_delta_for_targets, recommend_move_beam_all_with_deadline, tile_ev,
};

/// Configuration for clone-free recursive multiplayer MCTS / Expectimax search.
#[derive(Clone, Copy, Debug)]
pub struct MctsConfig {
    pub budget_ms: u64,
    pub max_iterations: usize,
    pub rollout_plies: usize,
    pub exploration: f32,
    /// Maximum per-search transposition-table entries before deterministic clear/reuse.
    pub tt_entries: usize,
}

impl Default for MctsConfig {
    fn default() -> Self {
        Self {
            budget_ms: 96,
            max_iterations: 320,
            rollout_plies: 4,
            exploration: 1.15,
            tt_entries: MAX_SEARCH_TT_ENTRIES,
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

const MAX_SEARCH_TT_ENTRIES: usize = 4096;

/// Reusable buffers for repeated MCTS calls (zero per-search board/path/rollout reallocation
/// after warm-up; bounded transposition table with deterministic clear-and-reuse replacement).
pub struct MctsWorkspace {
    work_board: Option<FastBoard>,
    undo_stack: Vec<(usize, Option<usize>, bool)>,
    path: Vec<usize>,
    frontier: Vec<usize>,
    ranked: Vec<(f64, usize)>,
    selected_move: Vec<usize>,
    tt: HashMap<EvalKey, f32>,
    arena: Vec<TreeNode>,
}

impl Default for MctsWorkspace {
    fn default() -> Self {
        Self {
            work_board: None,
            undo_stack: Vec::with_capacity(160),
            path: Vec::with_capacity(10),
            frontier: Vec::with_capacity(64),
            ranked: Vec::with_capacity(64),
            selected_move: Vec::with_capacity(8),
            tt: HashMap::with_capacity(512),
            arena: Vec::with_capacity(128),
        }
    }
}

impl MctsWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    fn prepare(&mut self, root: &FastBoard) {
        self.undo_stack.clear();
        self.path.clear();
        self.frontier.clear();
        self.ranked.clear();
        self.selected_move.clear();
        self.tt.clear();
        self.arena.clear();
        match self.work_board.as_mut() {
            Some(board) => board.copy_from(root),
            None => self.work_board = Some(root.clone()),
        }
    }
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

/// Applies Blitzkrieg 1-turn pocket annexation in place during rollouts (with exact undo tracking).
fn collapse_blitzkrieg_pockets_in_place(
    board: &mut FastBoard,
    just_moved: usize,
    undo_stack: &mut Vec<(usize, Option<usize>, bool)>,
) {
    let n = board.num_tiles();
    let n_nations = board.nation_ids.len().min(16);
    for def_idx in 0..n_nations {
        if def_idx == just_moved || board.territory_count(def_idx) == 0 {
            continue;
        }
        let mut visited = crate::board::Bitset::new(n);
        let mut queue = std::collections::VecDeque::new();
        for ti in 0..n {
            if board.owner[ti] == Some(def_idx) && board.is_capital[ti] {
                visited.set(ti);
                queue.push_back(ti);
            }
        }
        if queue.is_empty() {
            continue;
        }
        while let Some(cur) = queue.pop_front() {
            for &nb in board.adj(cur) {
                if board.owner[nb] == Some(def_idx) && !visited.contains(nb) {
                    visited.set(nb);
                    queue.push_back(nb);
                }
            }
        }
        let mut changes: Vec<(usize, Option<usize>)> = Vec::new();
        for ti in 0..n {
            if board.owner[ti] != Some(def_idx) || visited.contains(ti) {
                continue;
            }
            let mut counts = [0u8; 16];
            for &nb in board.adj(ti) {
                if let Some(o) = board.owner[nb] {
                    if o != def_idx && o < counts.len() {
                        counts[o] += 1;
                    }
                }
            }
            let mut best_owner = None;
            let mut best_cnt = 0u8;
            let mut tie = false;
            for (ni, &cnt) in counts.iter().enumerate() {
                if cnt > best_cnt {
                    best_cnt = cnt;
                    best_owner = Some(ni);
                    tie = false;
                } else if cnt > 0 && cnt == best_cnt {
                    tie = true;
                }
            }
            changes.push((ti, if tie { None } else { best_owner }));
        }
        for (ti, new_owner) in changes {
            let prev = board.apply_claim(ti, new_owner, false);
            undo_stack.push((ti, prev.0, prev.1));
        }
    }
}

/// Collapses disconnected non-capital Campaign tiles to neutral during deep rollout plies.
fn collapse_unsupplied_campaign_in_place(
    board: &mut FastBoard,
    actor_idx: usize,
    undo_stack: &mut Vec<(usize, Option<usize>, bool)>,
) {
    let n = board.num_tiles();
    let mut visited = crate::board::Bitset::new(n);
    let mut queue = std::collections::VecDeque::new();
    for ti in 0..n {
        if board.owner[ti] == Some(actor_idx) && board.is_capital[ti] {
            visited.set(ti);
            queue.push_back(ti);
        }
    }
    if queue.is_empty() {
        return;
    }
    while let Some(cur) = queue.pop_front() {
        for &nb in board.adj(cur) {
            let passable =
                board.owner[nb].is_some_and(|o| o == actor_idx || board.are_allied(actor_idx, o));
            if passable && !visited.contains(nb) {
                visited.set(nb);
                queue.push_back(nb);
            }
        }
    }
    let mut to_collapse = Vec::new();
    for (ti, &o) in board.owner.iter().enumerate().take(n) {
        if o == Some(actor_idx) && !visited.contains(ti) {
            to_collapse.push(ti);
        }
    }
    for ti in to_collapse {
        let prev = board.apply_claim(ti, None, false);
        undo_stack.push((ti, prev.0, prev.1));
    }
}

/// One stochastic outcome edge under a decision move, keyed by the full resulting board hash.
struct OutcomeEdge {
    state_hash: u64,
    child_id: usize,
}

/// Decision node in the multiplayer Max^n MCTS tree. Each candidate plan owns a chance layer
/// of state-keyed outcome children so different dice results never share statistics.
struct TreeNode {
    actor_idx: usize,
    /// Candidate plans at this node (`Vec<tile_idx>`), generated lazily.
    moves: Vec<Vec<usize>>,
    /// State-keyed chance outcomes parallel to `moves`.
    outcomes: Vec<Vec<OutcomeEdge>>,
    /// Optional prior EV / virtual visits (used for exact root seeding).
    prior_ev: Vec<f32>,
    prior_visits: Vec<u32>,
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
            outcomes: Vec::new(),
            prior_ev: Vec::new(),
            prior_visits: Vec::new(),
            visits: 0,
            value_sum: vec![0.0; n_nations],
            depth,
        }
    }

    fn set_moves(&mut self, moves: Vec<Vec<usize>>, prior_ev: Vec<f32>, prior_visits: Vec<u32>) {
        self.outcomes = (0..moves.len()).map(|_| Vec::new()).collect();
        self.prior_ev = prior_ev;
        self.prior_visits = prior_visits;
        self.moves = moves;
    }
}

const MAX_TREE_DEPTH: u8 = 5;
const MAX_TREE_NODES: usize = 2048;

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
    let weights = EvalWeights::for_mode(board.mode, board.campaign_enabled);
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
/// leaf evaluation, state-keyed chance outcomes, legal alliance-aware rollouts (70/20/10
/// policy), and a shared absolute deadline enforced throughout the search.
pub fn search_best_move_mcts_with_arc(
    game: &Game,
    topo: Arc<FastTopology>,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
) -> MctsResult {
    let mut workspace = MctsWorkspace::new();
    search_best_move_mcts_with_arc_and_workspace(
        game,
        topo,
        adjacency,
        nation_id,
        limit,
        cfg,
        &mut workspace,
    )
}

/// Workspace-reusing variant of [`search_best_move_mcts_with_arc`] for hot bot/simulation loops.
#[allow(clippy::too_many_arguments)]
pub fn search_best_move_mcts_with_arc_and_workspace(
    game: &Game,
    topo: Arc<FastTopology>,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
    cfg: MctsConfig,
    workspace: &mut MctsWorkspace,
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

    // Blitzkrieg allows multi-step snaking beyond the initial frontier, so never short-circuit
    // Blitzkrieg turns with the fixed-frontier subset solver.
    if root_board.mode != risk_core::GameMode::Blitzkrieg {
        if let Some(exact) = solve_endgame_if_small(&root_board, root_ni, limit) {
            let score =
                evaluate_board(&root_board, game, adjacency).score_for(&root_board, nation_id);
            return MctsResult {
                best_targets: exact,
                expected_score: score,
                iterations: 1,
                tt_hits: 0,
                extended_quiescence: false,
            };
        }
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
    let deadline_at = start + Duration::from_millis(effective_budget);

    let unsupplied = root_board.unsupplied_tiles(game, adjacency);
    let camp_cache = CampaignCache::build(game, &root_board, &unsupplied);
    let root_candidates = build_root_candidates(
        game,
        &root_board,
        nation_id,
        limit,
        &unsupplied,
        deadline_at,
    );
    if root_candidates.is_empty() {
        return MctsResult {
            best_targets: Vec::new(),
            expected_score: 0.0,
            iterations: 0,
            tt_hits: 0,
            extended_quiescence: false,
        };
    }

    let root_moves: Vec<Vec<usize>> = root_candidates
        .iter()
        .map(|list| {
            list.iter()
                .filter_map(|tid| root_board.id_to_idx().get(tid).copied())
                .collect()
        })
        .collect();

    let weights = EvalWeights::for_mode(root_board.mode, root_board.campaign_enabled);
    let num_nations = root_board.nation_ids.len().max(1);
    let tt_limit = cfg.tt_entries.clamp(256, 16_384);
    let base_scores: Vec<f32> = (0..num_nations)
        .map(|ni| evaluate_fast_board_with_campaign(&root_board, &camp_cache, &weights, ni))
        .collect();

    workspace.prepare(&root_board);
    let MctsWorkspace {
        work_board: work_board_opt,
        undo_stack,
        path,
        frontier,
        ranked,
        selected_move,
        tt,
        arena,
    } = workspace;
    let work_board = work_board_opt
        .as_mut()
        .expect("workspace board initialized");

    for (ni, &bs) in base_scores.iter().enumerate() {
        tt.insert(root_board.eval_key(ni), bs);
    }

    // Exact analytical root priors (virtual visit = 1) so good plans get explored immediately.
    let mut root_prior_ev: Vec<f32> = Vec::with_capacity(root_moves.len());
    for cand in &root_candidates {
        let ev = exact_expected_delta_for_targets(
            game,
            &root_board,
            root_ni,
            cand,
            &unsupplied,
            &weights,
            tt,
        );
        root_prior_ev.push(ev);
    }
    let root_prior_visits = vec![1u32; root_moves.len()];

    let mut root_node = TreeNode::new(root_ni, num_nations, 0);
    root_node.set_moves(root_moves, root_prior_ev, root_prior_visits);
    arena.push(root_node);

    let mut tt_hits = 0usize;
    let mut rng = FastRng(root_board.hash ^ root_board.rules_hash ^ 0x517c_c1b7_2722_0a95);
    let mut iters = 0usize;

    'search: while iters < effective_max_iters && Instant::now() < deadline_at {
        path.clear();
        let mark = undo_stack.len();
        let mut cur_id = 0usize;
        path.push(cur_id);

        // Selection + Progressive Widening through decision moves and state-keyed chance outcomes.
        let mut rollout_actor = root_ni;
        let mut rollout_depth = 0u8;
        let _ = (rollout_actor, rollout_depth);
        // Decision moves -> state-keyed chance outcomes down the Max^n tree.
        loop {
            let depth = arena[cur_id].depth;
            let actor = arena[cur_id].actor_idx;
            rollout_actor = actor;
            rollout_depth = depth;
            if depth >= MAX_TREE_DEPTH || num_nations < 2 || Instant::now() >= deadline_at {
                if Instant::now() >= deadline_at {
                    work_board.rollback_to(undo_stack, mark);
                    break 'search;
                }
                break;
            }
            if arena[cur_id].moves.is_empty() && cur_id != 0 {
                if Instant::now() >= deadline_at {
                    work_board.rollback_to(undo_stack, mark);
                    break 'search;
                }
                let step_cap = work_board.claim_allowance(actor);
                let moves = generate_node_moves(
                    game,
                    work_board,
                    actor,
                    step_cap,
                    &unsupplied,
                    4,
                    deadline_at,
                );
                arena[cur_id].set_moves(moves, Vec::new(), Vec::new());
            }
            if arena[cur_id].moves.is_empty() {
                break;
            }
            let num_moves = arena[cur_id].moves.len();
            let allowed = progressive_widening_limit(arena[cur_id].visits, num_moves, cur_id == 0)
                .max(1)
                .min(num_moves);

            // Choose a move by UCB1 over aggregated chance outcomes + virtual priors.
            let parent_log = (arena[cur_id].visits.max(1) as f32).ln().max(1.0);
            let mut best_m = 0usize;
            let mut best_ucb = f32::NEG_INFINITY;
            for m in 0..allowed {
                let prior_v = arena[cur_id].prior_visits.get(m).copied().unwrap_or(0) as f32;
                let prior_ev = arena[cur_id].prior_ev.get(m).copied().unwrap_or(0.0);
                let mut v = prior_v;
                let mut sum = prior_ev * prior_v;
                for edge in &arena[cur_id].outcomes[m] {
                    let child = &arena[edge.child_id];
                    v += child.visits as f32;
                    sum += child.value_sum[actor];
                }
                let ucb = if v <= 0.0 {
                    f32::INFINITY
                } else {
                    let mean = sum / v;
                    mean + cfg.exploration * (parent_log / v).sqrt()
                };
                if ucb > best_ucb {
                    best_ucb = ucb;
                    best_m = m;
                }
            }

            // Resolve the selected plan sequentially on the mutable simulation board.
            selected_move.clear();
            selected_move.extend_from_slice(&arena[cur_id].moves[best_m]);
            for &ti in selected_move.iter() {
                let p = work_board.attack_win_prob_with_game(game, actor, ti, &unsupplied);
                if p > 0.0 && (p >= 1.0 || rng.next_f64() < p) {
                    work_board.apply_capture_with_rules(ti, actor, undo_stack);
                }
            }
            if work_board.mode == risk_core::GameMode::Blitzkrieg {
                collapse_blitzkrieg_pockets_in_place(work_board, actor, undo_stack);
            }
            let state_hash = work_board.hash;
            let next_actor = next_alive_actor(work_board, actor);
            rollout_actor = next_actor;
            rollout_depth = depth + 1;

            // Chance layer: find or create the child for this exact resulting state.
            let existing_child = arena[cur_id].outcomes[best_m]
                .iter()
                .find(|edge| edge.state_hash == state_hash)
                .map(|edge| edge.child_id);
            if let Some(child_id) = existing_child {
                cur_id = child_id;
                path.push(cur_id);
                continue;
            }
            if arena.len() < MAX_TREE_NODES {
                let child_id = arena.len();
                arena.push(TreeNode::new(next_actor, num_nations, depth + 1));
                arena[cur_id].outcomes[best_m].push(OutcomeEdge {
                    state_hash,
                    child_id,
                });
                path.push(child_id);
            }
            break;
        }

        // Legal ranked policy rollouts (70% #1 / 20% #2 / 10% #3-#4) from the leaf.
        let mut cursor_actor = rollout_actor;
        let remaining_plies = effective_plies.saturating_sub(rollout_depth as usize);
        for _ply in 0..remaining_plies {
            if num_nations < 2 || Instant::now() >= deadline_at {
                break;
            }
            let step_cap = work_board.claim_allowance(cursor_actor);
            if step_cap > 0 {
                for _s in 0..step_cap {
                    if Instant::now() >= deadline_at {
                        break;
                    }
                    work_board.fill_legal_frontier(cursor_actor, frontier);
                    if frontier.is_empty() {
                        break;
                    }
                    ranked.clear();
                    ranked.extend(frontier.iter().map(|&ti| {
                        (
                            tile_ev(game, work_board, cursor_actor, ti, &unsupplied, &[]),
                            ti,
                        )
                    }));
                    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
                    let pick_idx = sample_policy_rank(ranked.len(), &mut rng);
                    let ti = ranked[pick_idx].1;
                    let p =
                        work_board.attack_win_prob_with_game(game, cursor_actor, ti, &unsupplied);
                    if p > 0.0 && (p >= 1.0 || rng.next_f64() < p) {
                        work_board.apply_capture_with_rules(ti, cursor_actor, undo_stack);
                    }
                }
            }
            // Dynamic rollout world rules: Blitzkrieg 1-turn pocket annexation & Campaign 3-ply collapse.
            if work_board.mode == risk_core::GameMode::Blitzkrieg {
                collapse_blitzkrieg_pockets_in_place(work_board, cursor_actor, undo_stack);
            } else if work_board.campaign_enabled && _ply >= 2 {
                collapse_unsupplied_campaign_in_place(work_board, cursor_actor, undo_stack);
            }
            cursor_actor = next_alive_actor(work_board, cursor_actor);
        }

        // Multi-nation delta vector backup (Max^n).
        let mut deltas = [0.0f32; 8];
        let mut deltas_vec: Vec<f32>;
        let delta_slice: &mut [f32] = if num_nations <= 8 {
            &mut deltas[..num_nations]
        } else {
            deltas_vec = vec![0.0f32; num_nations];
            &mut deltas_vec
        };
        for (ni, delta_slot) in delta_slice.iter_mut().enumerate() {
            let key = work_board.eval_key(ni);
            let abs_score = if let Some(&cached) = tt.get(&key) {
                tt_hits += 1;
                cached
            } else {
                let val = evaluate_fast_board_with_campaign(work_board, &camp_cache, &weights, ni);
                if tt.len() >= tt_limit {
                    tt.clear();
                }
                tt.insert(key, val);
                val
            };
            *delta_slot = abs_score - base_scores[ni];
        }

        work_board.rollback_to(undo_stack, mark);

        for &nid in path.iter() {
            let node = &mut arena[nid];
            node.visits += 1;
            for (ni, &d) in delta_slice.iter().enumerate() {
                node.value_sum[ni] += d;
            }
        }
        iters += 1;
    }

    // Use robust selection: start with Beam's #1 plan (index 0) and only switch to another
    // root arm when MCTS has gathered enough rollout visits to clearly outperform it.
    let mut best_pos = 0usize;
    let mut arm_means: Vec<(f32, f32)> = Vec::with_capacity(arena[0].moves.len());
    for m in 0..arena[0].moves.len() {
        let prior_v = arena[0].prior_visits.get(m).copied().unwrap_or(0) as f32;
        let prior_ev = arena[0].prior_ev.get(m).copied().unwrap_or(0.0);
        let mut v = prior_v;
        let mut sum = prior_ev * prior_v;
        for edge in &arena[0].outcomes[m] {
            let c = &arena[edge.child_id];
            v += c.visits as f32;
            sum += c.value_sum[root_ni];
        }
        let mean = if v > 0.0 { sum / v } else { f32::NEG_INFINITY };
        arm_means.push((mean, v));
    }
    let (mut best_mean, base_v) = arm_means.first().copied().unwrap_or((0.0, 0.0));
    for (m, &(mean, v)) in arm_means.iter().enumerate().skip(1) {
        if (v >= 4.0 && mean > best_mean + 0.15) || (base_v < 2.0 && mean > best_mean) {
            best_mean = mean;
            best_pos = m;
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
    deadline: Instant,
) -> Vec<Vec<usize>> {
    if limit == 0 || actor_idx >= board.nation_ids.len() {
        return Vec::new();
    }
    let nid = &board.nation_ids[actor_idx];
    let plans = recommend_move_beam_all_with_deadline(
        game,
        board,
        nid,
        limit,
        unsupplied,
        max_plans,
        Some(deadline),
    );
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
    deadline: Instant,
) -> Vec<Vec<String>> {
    let mut out = recommend_move_beam_all_with_deadline(
        game,
        board,
        nation_id,
        limit,
        unsupplied,
        6,
        Some(deadline),
    );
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

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{
        palette_preset, Game, GameConstants, GameMode, GamePhase, LegacyClaim,
        LegacyClaimedTerritory, LegacyTerritoryIdentity, StringId, TerritoryType,
    };
    use risk_map::{AdjacencyTable, Border, RkmMap, Territory};

    fn test_adj() -> AdjacencyTable {
        let vertices = ["A", "B", "C", "D"]
            .into_iter()
            .map(|id| Territory {
                id: id.to_owned(),
                nuclei: vec![],
            })
            .collect();
        let edges = [("A", "B"), ("B", "C"), ("C", "D")]
            .into_iter()
            .map(|(a, b)| Border {
                from: a.to_owned(),
                to: b.to_owned(),
            })
            .collect();
        AdjacencyTable::from_map(&RkmMap {
            codename: "mcts-test".to_owned(),
            display_name: "MCTS Test".to_owned(),
            author: "test".to_owned(),
            vertices,
            edges,
            base_layer_png: vec![],
            text_layer_png: None,
            checksum: [0; 64],
        })
    }

    fn test_game() -> Game {
        let mut game = Game::new(
            "g-mcts",
            GameMode::Conquest,
            GameConstants::default(),
            palette_preset(None),
            vec![],
        )
        .unwrap();
        let pal = game.palette.clone();
        game.map_codename = "mcts-test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.create_nation(&pal.sorted_color_set[0], "p1").unwrap();
        game.add_player("p2", "Bob").unwrap();
        game.create_nation(&pal.sorted_color_set[1], "p2").unwrap();
        let n1 = game.nations[0].identifier.id.clone();
        let n2 = game.nations[1].identifier.id.clone();
        let mk = |nid: &str, tid: &str, kind: TerritoryType| LegacyClaim {
            identifier: StringId::new(nid),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type: kind,
            },
        };
        game.claims = vec![
            mk(&n1, "A", TerritoryType::Capital),
            mk(&n1, "B", TerritoryType::Plain),
            mk(&n2, "D", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;
        game
    }

    #[test]
    fn mcts_workspace_reuse_is_deterministic() {
        let game = test_game();
        let adj = test_adj();
        let topo = Arc::new(FastTopology::from_adjacency(&adj));
        let cfg = MctsConfig {
            budget_ms: 1_000,
            max_iterations: 4,
            rollout_plies: 2,
            exploration: 1.15,
            tt_entries: 4096,
        };
        let nid = game.nations[0].identifier.id.clone();
        let mut ws = MctsWorkspace::new();
        let a = search_best_move_mcts_with_arc_and_workspace(
            &game,
            Arc::clone(&topo),
            &adj,
            &nid,
            1,
            cfg,
            &mut ws,
        );
        let b = search_best_move_mcts_with_arc_and_workspace(
            &game,
            Arc::clone(&topo),
            &adj,
            &nid,
            1,
            cfg,
            &mut ws,
        );
        let c = search_best_move_mcts_with_arc(&game, topo, &adj, &nid, 1, cfg);
        assert_eq!(a.iterations, b.iterations);
        assert_eq!(a.tt_hits, b.tt_hits);
        assert_eq!(a.best_targets, b.best_targets);
        assert_eq!(a.best_targets, c.best_targets);
        assert!(a.expected_score.is_finite());
        assert!(!a.best_targets.is_empty() || a.iterations == 0);
    }
}
