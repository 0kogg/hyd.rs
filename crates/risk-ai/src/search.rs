use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use risk_core::{Game, GameMode};
use risk_map::AdjacencyTable;

use crate::board::{EvalKey, FastBoard, FastTopology};
use crate::eval::{evaluate_board, evaluate_fast_board, EvalWeights};

/// Chess-style move classification emitted by Riskgine v5 (Beta, Experimental).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MoveGrade {
    Brilliant,
    Best,
    Good,
    Inaccuracy,
    Blunder,
}

impl MoveGrade {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brilliant => "Brilliant!!",
            Self::Best => "Best",
            Self::Good => "Good",
            Self::Inaccuracy => "Inaccuracy",
            Self::Blunder => "Blunder",
        }
    }

    pub fn commentary(self, display_name: &str, seed: u64) -> String {
        let pool: &[&str] = match self {
            Self::Brilliant => &[
                "Brilliant move from {name}!",
                "{name} just cooked something nasty.",
                "Absolute masterclass from {name}!",
                "Wait, did {name} just spot that line?!",
                "Textbook tactical find from {name}.",
            ],
            Self::Best => &[
                "Best move from {name}.",
                "Clean and sharp from {name}.",
                "{name} found the top line.",
                "Strong turn from {name}.",
                "Right on the money from {name}.",
            ],
            Self::Good => &[
                "Solid move from {name}.",
                "Reasonable turn from {name}.",
                "Keeps the momentum going for {name}.",
                "Nothing fancy, just solid play from {name}.",
                "Decent pickup by {name}.",
            ],
            Self::Inaccuracy => &[
                "Inaccuracy from {name}.",
                "Slightly questionable turn from {name}.",
                "{name} left some value on the table.",
                "Not quite optimal from {name}.",
                "A bit loose from {name}.",
            ],
            Self::Blunder => &[
                "Oh, that's a blunder from {name}!",
                "{name} might regret that one...",
                "Big miss from {name}!",
                "Ouch, rough turn from {name}.",
                "Riskgine just winced at {name}'s move.",
            ],
        };
        let template = pool[(seed as usize) % pool.len()];
        template.replace("{name}", display_name)
    }
}

/// Evaluation of a single transition (`before` -> `after`) for `actor_nation_id`.
#[derive(Clone, Debug)]
pub struct MoveAnalysis {
    pub grade: MoveGrade,
    /// Actual eval change from the actor's perspective (includes observed dice outcome).
    pub eval_delta: f32,
    /// Expected value of the actor's **chosen** decision (independent of dice luck).
    pub decision_ev: f32,
    /// Expected value of Riskgine's **best** candidate line.
    pub best_ev: f32,
    /// Expected opportunity loss (`(best_ev - decision_ev).max(0.0)`).
    pub ev_loss: f32,
    /// Observed dice luck (`actual_delta - decision_ev`; `0.0` when exact attempts are unknown).
    pub luck: f32,
    /// Single-move Chess.com-style accuracy percentage (`0.0..=100.0`).
    pub accuracy_pct: f32,
    pub before_win_prob: f32,
    pub after_win_prob: f32,
    pub suggested_targets: Vec<String>,
    /// Short factual reason tags explaining why the move earned its grade.
    pub tags: Vec<&'static str>,
    pub commentary: String,
    /// True when exact attempted targets were supplied (so `luck` is meaningful).
    pub has_luck: bool,
}

/// Adaptive beam width scaling smoothly with branching factor.
#[inline]
fn adaptive_beam_width(frontier_len: usize, limit: usize) -> usize {
    if frontier_len <= 4 || limit <= 1 {
        6
    } else if frontier_len <= 12 {
        12
    } else if frontier_len <= 24 {
        18
    } else {
        24
    }
}

/// Scores candidate frontier tiles and returns the top-`k` recommended territory IDs
/// using adaptive beam search with Campaign-aware exact dice probabilities, Allied Right
/// of Passage, and Tarjan articulation-point awareness.
pub fn recommend_move(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
) -> Vec<String> {
    let topo = Arc::new(FastTopology::from_adjacency(adjacency));
    let board = FastBoard::from_game_with_arc(game, topo);
    let unsupplied = board.unsupplied_tiles(game, adjacency);
    recommend_move_with_board(game, &board, nation_id, limit, &unsupplied)
}

pub fn recommend_move_with_board(
    game: &Game,
    board: &FastBoard,
    nation_id: &str,
    limit: usize,
    unsupplied: &BTreeSet<String>,
) -> Vec<String> {
    recommend_move_beam_all(game, board, nation_id, limit, unsupplied, 1)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Generates up to `max_plans` distinct high-scoring candidate plans (supports Blitzkrieg
/// multi-snake diversity so MCTS can compare multiple root snakes instead of just one).
pub fn recommend_move_beam_all(
    game: &Game,
    board: &FastBoard,
    nation_id: &str,
    limit: usize,
    unsupplied: &BTreeSet<String>,
    max_plans: usize,
) -> Vec<Vec<String>> {
    if limit == 0 || max_plans == 0 {
        return Vec::new();
    }
    let Some(ni) = board.nation_index(nation_id) else {
        return Vec::new();
    };

    // Precompute Tarjan articulation points for every living enemy once in O(V + E).
    let n_tiles = board.num_tiles();
    let mut enemy_choke = vec![false; n_tiles];
    for ei in 0..board.nation_ids.len() {
        if ei == ni || board.are_allied(ni, ei) || board.territory_count(ei) == 0 {
            continue;
        }
        let ap = board.articulation_points(ei);
        for (ti, &is_ap) in ap.iter().enumerate() {
            if is_ap {
                enemy_choke[ti] = true;
            }
        }
    }

    if board.mode == GameMode::Blitzkrieg {
        // Progressive beam search for diverse Blitzkrieg snake chains obeying Right of Passage.
        let base_passable = board.friendly_reach_mask(ni);
        let initial_frontier = board.legal_frontier(ni);
        if initial_frontier.is_empty() {
            return Vec::new();
        }
        let beam_width = adaptive_beam_width(initial_frontier.len(), limit).max(max_plans);
        let mut beam: Vec<(f64, Vec<usize>, Vec<bool>)> = vec![(0.0, Vec::new(), base_passable)];
        for _step in 0..limit {
            let mut next_beam: Vec<(f64, Vec<usize>, Vec<bool>)> = Vec::new();
            for (score, seq, passable) in &beam {
                let mut seen = vec![false; n_tiles];
                let mut candidates = Vec::new();
                for (ti, &is_p) in passable.iter().enumerate() {
                    if !is_p {
                        continue;
                    }
                    for &nb in board.adj(ti) {
                        if seen[nb] || passable[nb] {
                            continue;
                        }
                        if let Some(o) = board.owner[nb] {
                            if o == ni || board.are_allied(ni, o) {
                                continue;
                            }
                        }
                        seen[nb] = true;
                        candidates.push(nb);
                    }
                }
                if candidates.is_empty() {
                    next_beam.push((*score, seq.clone(), passable.clone()));
                    continue;
                }
                for nb in candidates {
                    let val = tile_ev(game, board, ni, nb, unsupplied, &enemy_choke);
                    let mut nseq = seq.clone();
                    nseq.push(nb);
                    let mut npass = passable.clone();
                    npass[nb] = true;
                    next_beam.push((score + val, nseq, npass));
                }
            }
            if next_beam.is_empty() {
                break;
            }
            next_beam.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut seen_sets: BTreeSet<Vec<usize>> = BTreeSet::new();
            let mut deduped = Vec::with_capacity(beam_width);
            for item in next_beam {
                let mut key = item.1.clone();
                key.sort_unstable();
                if seen_sets.insert(key) {
                    deduped.push(item);
                    if deduped.len() >= beam_width {
                        break;
                    }
                }
            }
            beam = deduped;
        }
        return beam
            .into_iter()
            .filter(|(_, seq, _)| !seq.is_empty())
            .take(max_plans)
            .map(|(_, seq, _)| {
                seq.into_iter()
                    .map(|idx| board.ids()[idx].clone())
                    .collect()
            })
            .collect();
    }

    // Standard / Campaign / Regicide / Brawl: rank legal frontier respecting Right of Passage.
    let frontier = board.legal_frontier(ni);
    if frontier.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, usize)> = frontier
        .iter()
        .map(|&nb| (tile_ev(game, board, ni, nb, unsupplied, &enemy_choke), nb))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let beam_width = adaptive_beam_width(scored.len(), limit).max(max_plans);
    let pool: Vec<(f64, usize)> = scored.into_iter().take(limit.max(6) + 10).collect();

    let mut beam: Vec<(f64, Vec<usize>)> = vec![(0.0, Vec::new())];
    for _step in 0..limit {
        let mut next_beam: Vec<(f64, Vec<usize>)> = Vec::new();
        for (score, seq) in &beam {
            for &(ev, nb) in &pool {
                if seq.contains(&nb) {
                    continue;
                }
                let adj_synergy = seq
                    .iter()
                    .filter(|&&prev| board.adj(prev).contains(&nb))
                    .count() as f64
                    * 0.14;
                let mut nseq = seq.clone();
                nseq.push(nb);
                next_beam.push((score + ev + adj_synergy, nseq));
            }
        }
        if next_beam.is_empty() {
            break;
        }
        next_beam.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut seen_sets: BTreeSet<Vec<usize>> = BTreeSet::new();
        let mut deduped = Vec::with_capacity(beam_width);
        for item in next_beam {
            let mut key = item.1.clone();
            key.sort_unstable();
            if seen_sets.insert(key) {
                deduped.push(item);
                if deduped.len() >= beam_width {
                    break;
                }
            }
        }
        beam = deduped;
    }

    beam.into_iter()
        .filter(|(_, seq)| !seq.is_empty())
        .take(max_plans)
        .map(|(_, seq)| {
            seq.into_iter()
                .map(|idx| board.ids()[idx].clone())
                .collect()
        })
        .collect()
}

pub(crate) fn tile_ev(
    game: &Game,
    board: &FastBoard,
    ni: usize,
    nb: usize,
    unsupplied: &BTreeSet<String>,
    enemy_choke: &[bool],
) -> f64 {
    let p_win = board.attack_win_prob_with_game(game, ni, nb, unsupplied);
    if p_win <= 0.0 {
        return 0.0;
    }
    let mut value = match board.owner[nb] {
        None => 1.35,
        Some(_) => {
            let mut v = 1.65;
            if board.is_capital[nb] {
                v += if board.mode == GameMode::Regicide {
                    12.0
                } else {
                    2.6
                };
            }
            v
        }
    };
    let friendly_adj = board
        .adj(nb)
        .iter()
        .filter(|&&k| board.owner[k] == Some(ni))
        .count();
    value += friendly_adj as f64 * 0.22;
    if board.campaign_enabled && !unsupplied.is_empty() && unsupplied.contains(&board.ids()[nb]) {
        value += 0.45;
    }
    if board.owner[nb].is_some() && nb < enemy_choke.len() && enemy_choke[nb] {
        let cut = board.supply_cut_count(nb);
        if cut > 0 {
            let weight = if board.mode == GameMode::Blitzkrieg {
                0.90
            } else if board.campaign_enabled {
                0.50
            } else {
                0.28
            };
            value += (cut as f64 * weight).min(4.5);
        }
    }
    value * p_win
}

/// Evaluates a completed move (`before` -> `after`) for `actor_nation_id` using
/// exact probability-weighted Expectimax grading.
pub fn analyze_transition(
    before: &Game,
    after: &Game,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    let topo = FastTopology::from_adjacency(adjacency);
    analyze_transition_with_attempts(
        before,
        after,
        &topo,
        adjacency,
        actor_nation_id,
        display_label,
        None,
    )
}

/// Same as `analyze_transition`, reusing a precomputed `FastTopology` cached on `MapBundle`.
pub fn analyze_transition_with_topology(
    before: &Game,
    after: &Game,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    analyze_transition_with_attempts(
        before,
        after,
        topo,
        adjacency,
        actor_nation_id,
        display_label,
        None,
    )
}

/// Exact EV + luck-separated move grading reusing a caller-owned `Arc<FastTopology>` (zero copy).
pub fn analyze_transition_with_arc(
    before: &Game,
    after: &Game,
    topo: Arc<FastTopology>,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
    attempted_targets: Option<&[String]>,
) -> MoveAnalysis {
    let before_board = FastBoard::from_game_with_arc(before, Arc::clone(&topo));
    let after_board = FastBoard::from_game_with_arc(after, topo);
    let before_eval = evaluate_board(&before_board, before, adjacency);
    let after_eval = evaluate_board(&after_board, after, adjacency);

    let b_ni = before_board.nation_index(actor_nation_id).unwrap_or(0);
    let a_ni = after_board.nation_index(actor_nation_id).unwrap_or(0);

    // Collision-safe per-search cache keyed by full EvalKey (map + rules + perspective + version).
    let mut tt: HashMap<EvalKey, f32> = HashMap::new();
    let b_score = before_eval.score_for(&before_board, actor_nation_id);
    let a_score = after_eval.score_for(&after_board, actor_nation_id);
    tt.insert(before_board.eval_key(b_ni), b_score);
    tt.insert(after_board.eval_key(a_ni), a_score);

    let b_prob = before_eval.win_prob_for(&before_board, actor_nation_id);
    let a_prob = after_eval.win_prob_for(&after_board, actor_nation_id);
    let reply_drop =
        enemy_best_response_loss_keyed(after, &after_board, adjacency, actor_nation_id, &mut tt);
    let actual_delta = (a_score - b_score) - reply_drop * 0.16;

    let b_unsup_all = before_board.unsupplied_tiles(before, adjacency);
    let allowed = before
        .allowed_claim_amount(actor_nation_id, adjacency)
        .min(6) as usize;
    let suggested_targets = recommend_move_with_board(
        before,
        &before_board,
        actor_nation_id,
        allowed,
        &b_unsup_all,
    );

    let weights = EvalWeights::default();
    let best_ev = exact_expected_delta_for_targets(
        before,
        &before_board,
        b_ni,
        &suggested_targets,
        &b_unsup_all,
        &weights,
        &mut tt,
    );

    let (decision_ev, luck, has_luck) = if let Some(attempts) = attempted_targets {
        let dev = exact_expected_delta_for_targets(
            before,
            &before_board,
            b_ni,
            attempts,
            &b_unsup_all,
            &weights,
            &mut tt,
        );
        // Observed outcome delta vs expected value of the exact decision.
        let l = (a_score - b_score) - dev;
        (dev, l, true)
    } else {
        (actual_delta, 0.0, false)
    };

    let ev_loss = (best_ev - decision_ev).max(0.0);
    let accuracy_pct = accuracy_from_avg_loss(ev_loss);

    let mut tags = Vec::new();
    let mut cut_enemy_supply = false;
    let mut crossed_claim = false;
    if let (Some(b_idx), Some(a_idx)) = (
        before_board.nation_index(actor_nation_id),
        after_board.nation_index(actor_nation_id),
    ) {
        let threshold = before_board.constants.claim_increase_threshold.max(1);
        let b_cnt = before_board.territory_count(b_idx);
        let a_cnt = after_board.territory_count(a_idx);
        if a_cnt / threshold as usize > b_cnt / threshold as usize {
            tags.push("Crossed +1 claim");
            crossed_claim = true;
        }
        let b_cap_threats = before_board.capital_enemy_neighbors(b_idx);
        let a_cap_threats = after_board.capital_enemy_neighbors(a_idx);
        if a_cap_threats > b_cap_threats {
            tags.push("Exposed capital");
        } else if a_cap_threats < b_cap_threats {
            tags.push("Secured capital");
        }
        if before_board.campaign_enabled {
            let a_unsup = after_board.unsupplied_tiles(after, adjacency);
            let b_own_unsup = count_owned_unsupplied(&b_unsup_all, &before_board, b_idx);
            let a_own_unsup = count_owned_unsupplied(&a_unsup, &after_board, a_idx);
            let b_enemy_unsup = b_unsup_all.len().saturating_sub(b_own_unsup);
            let a_enemy_unsup = a_unsup.len().saturating_sub(a_own_unsup);
            if a_enemy_unsup > b_enemy_unsup {
                tags.push("Cut supply line");
                cut_enemy_supply = true;
            }
            if a_own_unsup > b_own_unsup {
                tags.push("Self-cutoff");
            }
            if gained_campaign_feature(before, after, actor_nation_id, true) {
                tags.push("Took settlement");
            }
            if gained_campaign_feature(before, after, actor_nation_id, false) {
                tags.push("Took building");
            }
        }
    }

    // Grade strictly on decision quality (EV loss), NEVER on lucky dice rolls,
    // and stop already-winning nations from getting Brilliant on routine moves.
    let tactical_brilliance = cut_enemy_supply || (crossed_claim && decision_ev > best_ev + 0.6);
    let already_dominating = b_prob >= 0.85;
    let grade = if ev_loss <= 0.10
        && decision_ev >= best_ev + 1.0
        && decision_ev >= 2.2
        && (!already_dominating || tactical_brilliance)
    {
        MoveGrade::Brilliant
    } else if ev_loss <= 0.55 && decision_ev >= -0.2 {
        MoveGrade::Best
    } else if ev_loss <= 1.75 && decision_ev >= -0.6 {
        MoveGrade::Good
    } else if ev_loss <= 3.5 && decision_ev >= -1.8 {
        MoveGrade::Inaccuracy
    } else {
        MoveGrade::Blunder
    };

    if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) {
        if let (Some(b_idx), Some(a_idx)) = (
            before_board.nation_index(actor_nation_id),
            after_board.nation_index(actor_nation_id),
        ) {
            let missed_easy = suggested_targets.iter().any(|tid| {
                before_board.id_to_idx().get(tid).is_some_and(|&ti| {
                    before_board.attack_win_prob_with_game(before, b_idx, ti, &b_unsup_all) >= 0.80
                        && after_board.owner[ti] != Some(a_idx)
                        && !attempted_targets.is_some_and(|list| list.iter().any(|x| x == tid))
                })
            });
            if missed_easy {
                tags.push("Missed high-odds capture");
            }
        }
    }

    let seed = before_board.hash ^ after_board.hash.rotate_left(17);
    let mut commentary = grade.commentary(display_label, seed);
    if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) && !suggested_targets.is_empty()
    {
        commentary.push_str(&format!(" Best line: `{}`.", suggested_targets.join(", ")));
    }

    MoveAnalysis {
        grade,
        eval_delta: actual_delta,
        decision_ev,
        best_ev,
        ev_loss,
        luck,
        accuracy_pct,
        before_win_prob: b_prob,
        after_win_prob: a_prob,
        suggested_targets,
        tags,
        commentary,
        has_luck,
    }
}

/// Backwards-compatible wrapper accepting `&FastTopology`.
pub fn analyze_transition_with_attempts(
    before: &Game,
    after: &Game,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
    attempted_targets: Option<&[String]>,
) -> MoveAnalysis {
    analyze_transition_with_arc(
        before,
        after,
        Arc::new(topo.clone()),
        adjacency,
        actor_nation_id,
        display_label,
        attempted_targets,
    )
}

/// Evaluates a non-`/claim` Campaign side-action (`/build`, `/research`, `/strike`, `/nuke`).
/// Zero-copy `Arc<FastTopology>` variant; never compares against `/claim` targets.
pub fn analyze_campaign_action_with_arc(
    before: &Game,
    after: &Game,
    topo: Arc<FastTopology>,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    let before_board = FastBoard::from_game_with_arc(before, Arc::clone(&topo));
    let after_board = FastBoard::from_game_with_arc(after, topo);
    let before_eval = evaluate_board(&before_board, before, adjacency);
    let after_eval = evaluate_board(&after_board, after, adjacency);

    let b_score = before_eval.score_for(&before_board, actor_nation_id);
    let a_score = after_eval.score_for(&after_board, actor_nation_id);
    let b_prob = before_eval.win_prob_for(&before_board, actor_nation_id);
    let a_prob = after_eval.win_prob_for(&after_board, actor_nation_id);
    let delta = a_score - b_score;

    let grade = if delta >= 2.5 {
        MoveGrade::Best
    } else if delta >= -0.25 {
        MoveGrade::Good
    } else {
        MoveGrade::Inaccuracy
    };
    let ev_loss = (-delta).max(0.0);
    let commentary = match grade {
        MoveGrade::Best => format!("Strong Campaign play from {display_label}."),
        MoveGrade::Good => format!("Solid Campaign investment by {display_label}."),
        _ => format!("Expensive Campaign action by {display_label}."),
    };

    MoveAnalysis {
        grade,
        eval_delta: delta,
        decision_ev: delta,
        best_ev: delta.max(0.0),
        ev_loss,
        luck: 0.0,
        accuracy_pct: accuracy_from_avg_loss(ev_loss),
        before_win_prob: b_prob,
        after_win_prob: a_prob,
        suggested_targets: Vec::new(),
        tags: Vec::new(),
        commentary,
        has_luck: false,
    }
}

/// Evaluates a non-`/claim` Campaign side-action (`/build`, `/research`, `/strike`, `/nuke`).
/// Deliberately does NOT compare against `/claim` targets or emit `Missed high-odds capture`
/// or `Best line:` hints.
pub fn analyze_campaign_action_with_topology(
    before: &Game,
    after: &Game,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    analyze_campaign_action_with_arc(
        before,
        after,
        Arc::new(topo.clone()),
        adjacency,
        actor_nation_id,
        display_label,
    )
}

/// Exact probability-weighted Expectimax EV for a turn's targets (`0..=6` claims = at most 64
/// binary outcome branches). Eliminates the old `p >= 0.50` step discontinuity completely!
pub fn exact_expected_delta_for_targets(
    before: &Game,
    before_board: &FastBoard,
    nation_idx: usize,
    targets: &[String],
    unsupplied: &BTreeSet<String>,
    weights: &EvalWeights,
    tt: &mut HashMap<EvalKey, f32>,
) -> f32 {
    if targets.is_empty() {
        return 0.0;
    }

    // Group repeated targets (Campaign concentrated attacks): combined success prob = 1 - (1 - p)^k.
    let mut grouped: Vec<(usize, f64)> = Vec::new();
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for tid in targets {
        if let Some(&ti) = before_board.id_to_idx().get(tid) {
            *counts.entry(ti).or_insert(0) += 1;
        }
    }
    let mut order: Vec<usize> = counts.keys().copied().collect();
    order.sort_unstable();
    for ti in order {
        let p_single = before_board.attack_win_prob_with_game(before, nation_idx, ti, unsupplied);
        if p_single <= 0.0 {
            continue;
        }
        let k = counts[&ti].min(8) as i32;
        let p_combined = (1.0 - (1.0 - p_single).powi(k)).clamp(0.0, 1.0);
        grouped.push((ti, p_combined));
    }
    if grouped.is_empty() {
        return 0.0;
    }

    let base_key = before_board.eval_key(nation_idx);
    let base_score = *tt
        .entry(base_key)
        .or_insert_with(|| evaluate_fast_board(before_board, weights, nation_idx));

    // Exact 2^k Expectimax branch enumeration for up to 6 targets (64 branches max).
    let mut work = before_board.clone();
    let mut undo_stack: Vec<(usize, Option<usize>, bool)> = Vec::with_capacity(grouped.len() + 4);

    if grouped.len() <= 6 {
        let m = grouped.len();
        let total_branches = 1usize << m;
        let mut expected_delta = 0.0f64;

        for mask in 0..total_branches {
            let mut branch_prob = 1.0f64;
            for (bit, &(_, p)) in grouped.iter().enumerate() {
                if (mask >> bit) & 1 == 1 {
                    branch_prob *= p;
                } else {
                    branch_prob *= 1.0 - p;
                }
            }
            if branch_prob < 1e-9 {
                continue;
            }
            let mark = undo_stack.len();
            for (bit, &(ti, _)) in grouped.iter().enumerate() {
                if (mask >> bit) & 1 == 1 {
                    work.apply_capture_with_rules(ti, nation_idx, &mut undo_stack);
                }
            }
            let key = work.eval_key(nation_idx);
            let branch_score = *tt
                .entry(key)
                .or_insert_with(|| evaluate_fast_board(&work, weights, nation_idx));
            expected_delta += branch_prob * (branch_score - base_score) as f64;
            work.rollback_to(&mut undo_stack, mark);
        }
        return expected_delta as f32;
    }

    // Fallback for > 6 unique targets: probability-weighted marginal sum (still smooth, no 50% cliff!).
    let mut expected_delta = 0.0f64;
    for &(ti, p) in &grouped {
        let mark = undo_stack.len();
        work.apply_capture_with_rules(ti, nation_idx, &mut undo_stack);
        let key = work.eval_key(nation_idx);
        let s = *tt
            .entry(key)
            .or_insert_with(|| evaluate_fast_board(&work, weights, nation_idx));
        expected_delta += p * (s - base_score) as f64;
        work.rollback_to(&mut undo_stack, mark);
    }
    expected_delta as f32
}

fn count_owned_unsupplied(unsupplied: &BTreeSet<String>, board: &FastBoard, ni: usize) -> usize {
    unsupplied
        .iter()
        .filter(|tid| board.id_to_idx().get(*tid).and_then(|&ti| board.owner[ti]) == Some(ni))
        .count()
}

fn gained_campaign_feature(
    before: &Game,
    after: &Game,
    actor_nation_id: &str,
    settlement: bool,
) -> bool {
    after.claims.iter().any(|c| {
        if c.identifier.id != actor_nation_id {
            return false;
        }
        let tid = &c.territory.identity.raw_value;
        let was_mine = before
            .claim_by_territory(tid)
            .map(|x| x.identifier.id.as_str())
            == Some(actor_nation_id);
        if was_mine {
            return false;
        }
        if settlement {
            after.campaign.settlements.contains_key(tid)
        } else {
            after.campaign.buildings.contains_key(tid)
        }
    })
}

/// Formats a compact chess-style eval bar string (`**Best** (+3.4 · 78% est. win)`).
pub fn format_eval_badge(analysis: &MoveAnalysis) -> String {
    let pct = (analysis.after_win_prob * 100.0).round() as i32;
    format!(
        "**{}** ({:+.1} EV · {}% est. win)",
        analysis.grade.label(),
        analysis.decision_ev,
        pct.clamp(0, 100)
    )
}

/// Computes a Chess.com-style Accuracy % (`0.0..=100.0`) from average expected-value loss.
pub fn accuracy_from_avg_loss(avg_ev_loss: f32) -> f32 {
    (100.0 * (-0.18 * avg_ev_loss.max(0.0)).exp()).clamp(0.0, 100.0)
}

/// Public wrapper estimating strongest enemy nation's expected reply loss against `actor_nation_id`.
pub fn enemy_best_response_loss(
    after: &Game,
    after_board: &FastBoard,
    _topo: &FastTopology,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    _legacy_tt: &mut HashMap<u64, f32>,
) -> f32 {
    let mut tt = HashMap::new();
    enemy_best_response_loss_keyed(after, after_board, adjacency, actor_nation_id, &mut tt)
}

fn enemy_best_response_loss_keyed(
    after: &Game,
    after_board: &FastBoard,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    tt: &mut HashMap<EvalKey, f32>,
) -> f32 {
    let Some(actor_ni) = after_board.nation_index(actor_nation_id) else {
        return 0.0;
    };
    let unsup = after_board.unsupplied_tiles(after, adjacency);
    let weights = EvalWeights::default();
    let base_key = after_board.eval_key(actor_ni);
    let actor_base = *tt
        .entry(base_key)
        .or_insert_with(|| evaluate_fast_board(after_board, &weights, actor_ni));

    let mut worst_drop = 0.0f32;
    let mut work = after_board.clone();
    let mut undo_stack: Vec<(usize, Option<usize>, bool)> = Vec::with_capacity(16);

    for (ei, enemy_id) in after_board.nation_ids.iter().enumerate() {
        if ei == actor_ni
            || after_board.are_allied(actor_ni, ei)
            || after_board.territory_count(ei) == 0
        {
            continue;
        }
        let enemy_limit = after.allowed_claim_amount(enemy_id, adjacency).min(4) as usize;
        if enemy_limit == 0 {
            continue;
        }
        let enemy_plan =
            recommend_move_with_board(after, after_board, enemy_id, enemy_limit, &unsup);
        let hits_actor: Vec<String> = enemy_plan
            .into_iter()
            .filter(|tid| {
                after_board
                    .id_to_idx()
                    .get(tid)
                    .is_some_and(|&ti| after_board.owner[ti] == Some(actor_ni))
            })
            .collect();
        if hits_actor.is_empty() {
            continue;
        }
        // Joint 2^k Expectimax over the enemy's actual reply targets against `actor_ni`.
        let mut grouped: Vec<(usize, f64)> = Vec::new();
        for tid in &hits_actor {
            if let Some(&ti) = after_board.id_to_idx().get(tid) {
                let p = after_board.attack_win_prob_with_game(after, ei, ti, &unsup);
                if p > 0.0 {
                    grouped.push((ti, p));
                }
            }
        }
        if grouped.is_empty() {
            continue;
        }
        let m = grouped.len().min(4);
        let mut exp_drop = 0.0f64;
        for mask in 1usize..(1usize << m) {
            let mut bprob = 1.0f64;
            for (bit, &(_, p)) in grouped.iter().take(m).enumerate() {
                bprob *= if (mask >> bit) & 1 == 1 { p } else { 1.0 - p };
            }
            if bprob < 1e-9 {
                continue;
            }
            let mark = undo_stack.len();
            for (bit, &(ti, _)) in grouped.iter().take(m).enumerate() {
                if (mask >> bit) & 1 == 1 {
                    work.apply_capture_with_rules(ti, ei, &mut undo_stack);
                }
            }
            let k = work.eval_key(actor_ni);
            let after_s = *tt
                .entry(k)
                .or_insert_with(|| evaluate_fast_board(&work, &weights, actor_ni));
            exp_drop += bprob * (actor_base - after_s).max(0.0) as f64;
            work.rollback_to(&mut undo_stack, mark);
        }
        if (exp_drop as f32) > worst_drop {
            worst_drop = exp_drop as f32;
        }
    }
    worst_drop
}

/// Renders a compact unicode win-probability bar (e.g. `🟩🟩🟩🟩⬜⬜⬜⬜⬜⬜`).
pub fn format_win_bar(win_prob: f32, width: usize) -> String {
    let w = width.max(1);
    let filled = ((win_prob.clamp(0.0, 1.0) * w as f32).round() as usize).min(w);
    let mut out = String::with_capacity(w * 4);
    for i in 0..w {
        out.push(if i < filled { '🟩' } else { '⬜' });
    }
    out
}
