use std::collections::{BTreeSet, HashMap};

use risk_core::{Game, GameMode, TerritoryType};
use risk_map::AdjacencyTable;

use crate::board::{FastBoard, FastTopology};
use crate::eval::evaluate_board;

const BEAM_WIDTH: usize = 12;

/// Chess-style move classification emitted by Riskgine v1.2 (Beta / Experimental).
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
                "Textbook dominance from {name}.",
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
    /// Actual eval change from the actor's perspective (positive = gained ground/advantage).
    pub eval_delta: f32,
    /// Expected eval loss relative to Riskgine's best candidate line (0.0 = optimal or better).
    pub ev_loss: f32,
    pub before_win_prob: f32,
    pub after_win_prob: f32,
    pub suggested_targets: Vec<String>,
    /// Short factual reason tags explaining why the move earned its grade.
    pub tags: Vec<&'static str>,
    pub commentary: String,
}

/// Scores candidate frontier tiles and returns the top-`k` recommended territory IDs
/// using a fast multi-target **beam combo search** (width 12) with Campaign-aware exact
/// dice probabilities (zero RNG). In `Blitzkrieg`, expands the frontier progressively.
pub fn recommend_move(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
) -> Vec<String> {
    let topo = FastTopology::from_adjacency(adjacency);
    let board = FastBoard::from_game_with_topology(game, &topo);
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
    if limit == 0 {
        return Vec::new();
    }
    let Some(ni) = board.nation_index(nation_id) else {
        return Vec::new();
    };

    if board.mode == GameMode::Blitzkrieg {
        // Progressive beam search for high-value Blitzkrieg snake chains.
        let base_owned: BTreeSet<usize> = board
            .owner
            .iter()
            .enumerate()
            .filter_map(|(ti, &o)| (o == Some(ni)).then_some(ti))
            .collect();
        let mut beam: Vec<(f64, Vec<usize>, BTreeSet<usize>)> = vec![(0.0, Vec::new(), base_owned)];
        for _step in 0..limit {
            let mut next_beam: Vec<(f64, Vec<usize>, BTreeSet<usize>)> = Vec::new();
            for (score, seq, owned) in &beam {
                let mut candidates = BTreeSet::new();
                for &ti in owned {
                    for &nb in &board.adj[ti] {
                        if !owned.contains(&nb) {
                            candidates.insert(nb);
                        }
                    }
                }
                for nb in candidates {
                    let val = tile_ev(game, board, ni, nb, unsupplied);
                    let mut nseq = seq.clone();
                    nseq.push(nb);
                    let mut nowned = owned.clone();
                    nowned.insert(nb);
                    next_beam.push((score + val, nseq, nowned));
                }
            }
            if next_beam.is_empty() {
                break;
            }
            next_beam.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut seen_sets: BTreeSet<Vec<usize>> = BTreeSet::new();
            let mut deduped = Vec::with_capacity(BEAM_WIDTH);
            for item in next_beam {
                let mut key = item.1.clone();
                key.sort_unstable();
                if seen_sets.insert(key) {
                    deduped.push(item);
                    if deduped.len() >= BEAM_WIDTH {
                        break;
                    }
                }
            }
            beam = deduped;
        }
        return beam
            .into_iter()
            .next()
            .map(|(_, seq, _)| seq.into_iter().map(|idx| board.ids[idx].clone()).collect())
            .unwrap_or_default();
    }

    // Standard / Campaign / Regicide: rank top frontier candidates then pick the best
    // non-overlapping combination via small beam search (rewards clustering & encirclement).
    let mut scored: Vec<(f64, usize)> = Vec::new();
    let mut seen = vec![false; board.ids.len()];
    for ti in 0..board.ids.len() {
        if board.owner[ti] != Some(ni) {
            continue;
        }
        for &nb in &board.adj[ti] {
            if seen[nb] || board.owner[nb] == Some(ni) {
                continue;
            }
            seen[nb] = true;
            let ev = tile_ev(game, board, ni, nb, unsupplied);
            scored.push((ev, nb));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pool: Vec<(f64, usize)> = scored.into_iter().take(limit.max(6) + 8).collect();
    if pool.is_empty() {
        return Vec::new();
    }

    let mut beam: Vec<(f64, Vec<usize>)> = vec![(0.0, Vec::new())];
    for _step in 0..limit {
        let mut next_beam: Vec<(f64, Vec<usize>)> = Vec::new();
        for (score, seq) in &beam {
            for &(ev, nb) in &pool {
                if seq.contains(&nb) {
                    continue;
                }
                // Synergy bonus when two picked tiles are adjacent (stronger frontline / encirclement).
                let adj_synergy = seq
                    .iter()
                    .filter(|&&prev| board.adj[prev].contains(&nb))
                    .count() as f64
                    * 0.12;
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
        let mut deduped = Vec::with_capacity(BEAM_WIDTH);
        for item in next_beam {
            let mut key = item.1.clone();
            key.sort_unstable();
            if seen_sets.insert(key) {
                deduped.push(item);
                if deduped.len() >= BEAM_WIDTH {
                    break;
                }
            }
        }
        beam = deduped;
    }

    beam.into_iter()
        .next()
        .map(|(_, seq)| seq.into_iter().map(|idx| board.ids[idx].clone()).collect())
        .unwrap_or_default()
}

fn tile_ev(
    game: &Game,
    board: &FastBoard,
    ni: usize,
    nb: usize,
    unsupplied: &BTreeSet<String>,
) -> f64 {
    let p_win = board.attack_win_prob_with_game(game, ni, nb, unsupplied);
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
    let friendly_adj = board.adj[nb]
        .iter()
        .filter(|&&k| board.owner[k] == Some(ni))
        .count();
    value += friendly_adj as f64 * 0.25;
    if !unsupplied.is_empty() && unsupplied.contains(&board.ids[nb]) {
        value += 0.4; // Weak unsupplied enemy tiles are prime targets.
    }
    if board.owner[nb].is_some() {
        let cut = board.supply_cut_count(nb);
        if cut > 0 {
            let weight = if board.mode == GameMode::Blitzkrieg {
                0.85
            } else if board.campaign_enabled {
                0.45
            } else {
                0.25
            };
            value += (cut as f64 * weight).min(4.0);
        }
    }
    value * p_win
}

/// Evaluates a completed move (`before` -> `after`) for `actor_nation_id` using
/// **opportunity-cost grading** (actual result vs Riskgine's best candidate line)
/// plus 1-step enemy counter-threat scoring.
pub fn analyze_transition(
    before: &Game,
    after: &Game,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    let topo = FastTopology::from_adjacency(adjacency);
    analyze_transition_with_topology(
        before,
        after,
        &topo,
        adjacency,
        actor_nation_id,
        display_label,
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
    let before_board = FastBoard::from_game_with_topology(before, topo);
    let after_board = FastBoard::from_game_with_topology(after, topo);
    let before_eval = evaluate_board(&before_board, before, adjacency);
    let after_eval = evaluate_board(&after_board, after, adjacency);

    // Lightweight Zobrist transposition cache for simulated candidate boards.
    let mut tt: HashMap<u64, f32> = HashMap::new();
    tt.insert(
        before_board.hash,
        before_eval.score_for(&before_board, actor_nation_id),
    );
    tt.insert(
        after_board.hash,
        after_eval.score_for(&after_board, actor_nation_id),
    );

    let b_score = before_eval.score_for(&before_board, actor_nation_id);
    let a_score = after_eval.score_for(&after_board, actor_nation_id);
    let b_prob = before_eval.win_prob_for(&before_board, actor_nation_id);
    let a_prob = after_eval.win_prob_for(&after_board, actor_nation_id);
    let reply_drop = enemy_best_response_loss(
        after,
        &after_board,
        topo,
        adjacency,
        actor_nation_id,
        &mut tt,
    );
    let eval_delta = (a_score - b_score) - reply_drop * 0.18;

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

    // Build expected-value reference board from Riskgine's best candidate move so grading
    // catches missed opportunities even when `eval_delta > 0`.
    let best_expected_delta = expected_delta_for_targets(
        before,
        &before_board,
        topo,
        adjacency,
        actor_nation_id,
        &suggested_targets,
        &mut tt,
    );
    let ev_loss = (best_expected_delta - eval_delta).max(0.0);

    let grade = if eval_delta > best_expected_delta + 1.2 && eval_delta >= 2.0 {
        MoveGrade::Brilliant
    } else if ev_loss <= 0.6 && eval_delta >= -0.2 {
        MoveGrade::Best
    } else if ev_loss <= 1.8 && eval_delta >= -0.5 {
        MoveGrade::Good
    } else if ev_loss <= 3.6 && eval_delta >= -1.8 {
        MoveGrade::Inaccuracy
    } else {
        MoveGrade::Blunder
    };

    let seed = before_board.hash ^ after_board.hash.rotate_left(17);
    let mut commentary = grade.commentary(display_label, seed);
    if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) && !suggested_targets.is_empty()
    {
        commentary.push_str(&format!(" Best line: `{}`.", suggested_targets.join(", ")));
    }

    let mut tags = Vec::new();
    if let (Some(b_ni), Some(a_ni)) = (
        before_board.nation_index(actor_nation_id),
        after_board.nation_index(actor_nation_id),
    ) {
        let threshold = before_board.constants.claim_increase_threshold.max(1);
        let b_cnt = before_board.territory_count(b_ni);
        let a_cnt = after_board.territory_count(a_ni);
        if a_cnt / threshold as usize > b_cnt / threshold as usize {
            tags.push("Crossed +1 claim");
        }
        let b_cap_threats = before_board.capital_enemy_neighbors(b_ni);
        let a_cap_threats = after_board.capital_enemy_neighbors(a_ni);
        if a_cap_threats > b_cap_threats {
            tags.push("Exposed capital");
        } else if a_cap_threats < b_cap_threats {
            tags.push("Secured capital");
        }
        if before_board.campaign_enabled {
            let b_unsup = before_board.unsupplied_tiles(before, adjacency);
            let a_unsup = after_board.unsupplied_tiles(after, adjacency);
            let b_own_unsup = b_unsup
                .iter()
                .filter(|tid| {
                    before_board
                        .id_to_idx
                        .get(*tid)
                        .and_then(|&ti| before_board.owner[ti])
                        == Some(b_ni)
                })
                .count();
            let a_own_unsup = a_unsup
                .iter()
                .filter(|tid| {
                    after_board
                        .id_to_idx
                        .get(*tid)
                        .and_then(|&ti| after_board.owner[ti])
                        == Some(a_ni)
                })
                .count();
            let b_enemy_unsup = b_unsup.len().saturating_sub(b_own_unsup);
            let a_enemy_unsup = a_unsup.len().saturating_sub(a_own_unsup);
            if a_enemy_unsup > b_enemy_unsup {
                tags.push("Cut supply line");
            }
            if a_own_unsup > b_own_unsup {
                tags.push("Self-cutoff");
            }
            let gained_settlement = after.claims.iter().any(|c| {
                c.identifier.id == actor_nation_id
                    && before
                        .claim_by_territory(&c.territory.identity.raw_value)
                        .map(|x| x.identifier.id.as_str())
                        != Some(actor_nation_id)
                    && after
                        .campaign
                        .settlements
                        .contains_key(&c.territory.identity.raw_value)
            });
            if gained_settlement {
                tags.push("Took settlement");
            }
            let gained_building = after.claims.iter().any(|c| {
                c.identifier.id == actor_nation_id
                    && before
                        .claim_by_territory(&c.territory.identity.raw_value)
                        .map(|x| x.identifier.id.as_str())
                        != Some(actor_nation_id)
                    && after
                        .campaign
                        .buildings
                        .contains_key(&c.territory.identity.raw_value)
            });
            if gained_building {
                tags.push("Took building");
            }
        }
        if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) {
            let b_unsup = before_board.unsupplied_tiles(before, adjacency);
            let missed_easy = suggested_targets.iter().any(|tid| {
                before_board.id_to_idx.get(tid).is_some_and(|&ti| {
                    before_board.attack_win_prob_with_game(before, b_ni, ti, &b_unsup) >= 0.80
                        && after_board.owner[ti] != Some(a_ni)
                })
            });
            if missed_easy {
                tags.push("Missed high-odds capture");
            }
        }
    }

    MoveAnalysis {
        grade,
        eval_delta,
        ev_loss,
        before_win_prob: b_prob,
        after_win_prob: a_prob,
        suggested_targets,
        tags,
        commentary,
    }
}

fn expected_delta_for_targets(
    before: &Game,
    before_board: &FastBoard,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    targets: &[String],
    tt: &mut HashMap<u64, f32>,
) -> f32 {
    if targets.is_empty() {
        return 0.0;
    }
    let Some(ni) = before_board.nation_index(nation_id) else {
        return 0.0;
    };
    let unsupplied = before_board.unsupplied_tiles(before, adjacency);
    let mut sim_game = before.clone();
    let mut total_prob_weight = 0.0f64;

    for tid in targets {
        let Some(&ti) = before_board.id_to_idx.get(tid) else {
            continue;
        };
        let p = before_board.attack_win_prob_with_game(before, ni, ti, &unsupplied);
        total_prob_weight += p;
        // Apply high-probability captures (>= 0.50) to estimate the realistic best-line board.
        if p >= 0.50 {
            sim_game
                .claims
                .retain(|c| c.territory.identity.raw_value != *tid);
            sim_game.claims.push(risk_core::LegacyClaim {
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

    let sim_board = FastBoard::from_game_with_topology(&sim_game, topo);
    let sim_score = *tt.entry(sim_board.hash).or_insert_with(|| {
        evaluate_board(&sim_board, &sim_game, adjacency).score_for(&sim_board, nation_id)
    });
    let before_score = *tt.entry(before_board.hash).or_insert_with(|| {
        evaluate_board(before_board, before, adjacency).score_for(before_board, nation_id)
    });
    let raw_best = sim_score - before_score;

    // Slight blend with probability-weighted count so risky <50% snipes still credit EV.
    raw_best.max(total_prob_weight as f32 * 0.9)
}

/// Formats a compact chess-style eval bar string (`**Best** (+3.4 · 78% win chance)`).
pub fn format_eval_badge(analysis: &MoveAnalysis) -> String {
    let pct = (analysis.after_win_prob * 100.0).round() as i32;
    format!(
        "**{}** ({:+.1} · {}% win chance)",
        analysis.grade.label(),
        analysis.eval_delta,
        pct.clamp(0, 100)
    )
}

/// Computes a Chess.com-style Accuracy % (`0.0..=100.0`) from average expected-value loss.
pub fn accuracy_from_avg_loss(avg_ev_loss: f32) -> f32 {
    (100.0 * (-0.18 * avg_ev_loss.max(0.0)).exp()).clamp(0.0, 100.0)
}

/// Estimates the strongest neighboring enemy nation's best single-turn counter-attack EV
/// against `actor_nation_id` on `after_board` (2-turn counter-play lookahead).
pub fn enemy_best_response_loss(
    after: &Game,
    after_board: &FastBoard,
    topo: &FastTopology,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    tt: &mut HashMap<u64, f32>,
) -> f32 {
    let Some(actor_ni) = after_board.nation_index(actor_nation_id) else {
        return 0.0;
    };
    let unsup = after_board.unsupplied_tiles(after, adjacency);
    let actor_base = *tt.entry(after_board.hash).or_insert_with(|| {
        evaluate_board(after_board, after, adjacency).score_for(after_board, actor_nation_id)
    });

    let mut worst_drop = 0.0f32;
    for (ei, enemy_id) in after_board.nation_ids.iter().enumerate() {
        if ei == actor_ni || after_board.territory_count(ei) == 0 {
            continue;
        }
        let enemy_limit = after.allowed_claim_amount(enemy_id, adjacency).min(4) as usize;
        if enemy_limit == 0 {
            continue;
        }
        let enemy_plan =
            recommend_move_with_board(after, after_board, enemy_id, enemy_limit, &unsup);
        let mut sim = after.clone();
        let mut changed = false;
        for tid in &enemy_plan {
            let Some(&ti) = after_board.id_to_idx.get(tid) else {
                continue;
            };
            if after_board.owner[ti] != Some(actor_ni) {
                continue;
            }
            let p = after_board.attack_win_prob_with_game(after, ei, ti, &unsup);
            if p >= 0.55 {
                changed = true;
                sim.claims
                    .retain(|c| c.territory.identity.raw_value != *tid);
                sim.claims.push(risk_core::LegacyClaim {
                    identifier: risk_core::StringId::new(enemy_id.as_str()),
                    territory: risk_core::LegacyClaimedTerritory {
                        identity: risk_core::LegacyTerritoryIdentity {
                            raw_value: tid.clone(),
                        },
                        territory_type: TerritoryType::Plain,
                    },
                });
            }
        }
        if !changed {
            continue;
        }
        let sim_board = FastBoard::from_game_with_topology(&sim, topo);
        let actor_after_reply = *tt.entry(sim_board.hash).or_insert_with(|| {
            evaluate_board(&sim_board, &sim, adjacency).score_for(&sim_board, actor_nation_id)
        });
        let drop = (actor_base - actor_after_reply).max(0.0);
        if drop > worst_drop {
            worst_drop = drop;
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
